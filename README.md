# Vaultline

**Application-aware backup & disaster recovery for Linux VPSes.**

Vaultline turns one declarative *Application Recovery Definition* — everything
an application needs to be recreated, declared in a single YAML file — into
scheduled, verified, restorable backups. It orchestrates the mature backup
engine [restic](https://restic.net) instead of reimplementing deduplication,
compression, or encryption.

## Getting started

1. **Install** — a prebuilt binary (see [Install](#install) below), or build
   from source: `cargo build --release`. The only runtime requirement is a
   restic binary.

2. **Create a configuration** — run `vaultline init` and pick a storage
   backend template: `local`, `s3`, `sftp`, or `ftp` — the four backends
   Vaultline implements. Prefer `sftp` for a remote server. `ftp` exists
   for servers that offer nothing else: it is generated with FTPS, and
   plaintext FTP (`tls: none`) sends the FTP password unencrypted — see
   [docs/vps.md](docs/vps.md#ftp-and-ftps).

   ```sh
   vaultline init                    # interactive: prompts for name + backend
   vaultline init --name my-app --template local   # scriptable form
   ```

   This writes a commented `vaultline.yml`: a **valid** configuration with
   sensible defaults, generated from the real schema. Every secret field
   names an environment variable — Vaultline never stores credentials in
   the file.

3. **Edit the generated file** — set your application's real paths and the
   values marked `# CHANGE`, then export the variables it names:

   ```sh
   export RESTIC_PASSWORD_MY_APP=...
   ```

4. **Validate it** — `vaultline validate` checks the file against the
   schema and reports **every** problem at once (exit 0 = valid).

5. **First backup**:

   ```sh
   vaultline backup run
   vaultline backup list
   ```

6. **Verify it** — `vaultline backup verify` proves the snapshot restorable
   at the level the configuration demands (L1 "command succeeded" through
   L6 "full recovery rehearsal").

7. **Restore** — `vaultline restore latest` executes the definition's
   restore procedure. The full disaster runbook (VPS destroyed → fresh
   VPS → restore → operational) is
   [docs/disaster-recovery.md](docs/disaster-recovery.md); a complete VPS
   walkthrough with SFTP storage and systemd scheduling is
   [docs/vps.md](docs/vps.md).

That flow — install → init → choose backend → edit → validate → backup →
verify → restore — is the entire first-run experience. The rest of this
file explains the product; [docs/config.md](docs/config.md) is the full
configuration reference.

## The problem

Modern VPS applications are compositions: git repos, configuration, a
PostgreSQL database, uploaded files, Docker volumes, credentials, deployment
metadata. Existing tools protect individual data sources extremely well; the
operator still carries the composition burden — what to back up, in what
order, how to get a consistent database dump, where each backup lives, how
retention works, how to verify it, and how to reconstruct the application.
**Application recovery is a composition problem, not a file-copy problem.**

## The idea

One engine-agnostic definition per application (`vaultline.yml`):

- **sources** — files, git remotes, and config *references* (recorded, never
  copied: secrets stay where they are)
- **databases** — captured through their engine's consistency mechanism,
  never by copying live database files
- **volumes** — Docker volumes with explicit capture semantics
- **storage** — where the repository lives; credentials are environment
  variable names, never literals
- **retention** — deterministic and explainable
- **verification** — a level from L1 (command succeeded) to L6 (full
  application recovery test), the distinction between "backup created" and
  "backup proven restorable"
- **restore procedure** — the ordered steps a fresh host follows after a
  disaster

Restore is first-class from day one: the disaster scenario — VPS destroyed,
new VPS, install, connect repository, restore, verify, operational — is the
defining end-to-end test.

## What it does today

- `vaultline init` — write a commented, valid configuration template for a
  storage backend (interactive prompt or `--template`; safe by default:
  never overwrites an existing file)
- `vaultline validate` — strict configuration checking: unknown fields are
  rejected, and **every** validation failure is reported at once
- `vaultline backup run` — execute the definition against restic: quiesce
  rules, git mirror staging, config references recorded but never copied,
  **per-engine database dumps** (PostgreSQL `pg_dump -Fc`, MySQL/MariaDB
  `mysqldump`, SQLite via the Online Backup API — credentials never in
  argv), **all three volume capture semantics** (direct; sidecar — a
  read-only sidecar container for hosts that cannot reach docker
  mountpoints; pause-first — the declared writer is paused and ALWAYS
  unpaused, even on capture failure), repository initialization on
  first use, the vanished-source pre-flight (a missing capture path
  aborts the run), the backup, and the inline L2 integrity check when
  the policy demands it; the snapshot (engine reference, database
  metadata, capture paths, verification level actually reached, what
  it can reconstruct) is recorded in the state file
- `vaultline backup list` / `backup inspect` — the recorded snapshots
  per application and their full records
- `vaultline restore <snapshot>` — executes the definition's restore
  procedure sandbox-then-promote: **existing files are never
  overwritten**, databases restore through their engine's tool, volumes
  restore through their recorded capture path, health endpoints are
  polled; `--path-map` + the configuration's `path_map` translate
  declared production targets across platforms (ADR-008)
- `vaultline backup verify` — proves the verification policy L3–L6,
  including the full recovery rehearsal at L6 with executable app
  checks, and records the level actually reached
- `vaultline backup prune` — explainable retention (per-snapshot
  reasons, dry-run by default, engine cross-check before any forget;
  an interrupted space reclamation is recorded and retried)
- `vaultline backup unlock` — recovery after a crashed run: removes
  stale restic repository locks through restic's own `unlock`, never a
  live one ([recovery steps](docs/cli.md#recovering-from-an-interrupted-run))
- `vaultline schedule run` / `doctor` / `status` / `timer` — the
  operations surface (due-ness execution, diagnostics, systemd units)
- `vaultline version` — the versioned surfaces (binary, state schema,
  engine) in human and machine forms
- storage backends: local (fully integration-tested), S3-compatible
  (proven against an S3 protocol server), SFTP (key-file/known-hosts wiring with
  enforced host-key verification and connection timeouts, or
  agent/ssh-config auth), and FTP/FTPS through restic's rclone backend
  (FTPS with certificate verification always on; plaintext only by an
  explicit `tls: none`, which warns on every run) — SFTP and FTP proven
  against loopback servers, including unknown/changed host keys,
  untrusted certificates, rejected logins, stalled servers, and
  interrupted uploads (ADR-011)
- the canonical recovery model (ADR-003), typed YAML configuration
  (ADR-004, ADR-010), the error model with documented exit codes,
  structured logging, named metrics, the benchmark baseline with a
  regression gate
- supply-chain verification from day one: cargo-vet (with public audit-store
  imports and certified direct dependencies) and cargo-deny
- release machinery: installers with checksum verification, the
  tag-driven release workflow, and the reproducible release checklist

The remaining honesty items — the Desktop-VM mountpoint gate, the
non-Linux-unix lock degradation, the unmapped-target OS interpretation,
and the pre-0.8.0 capture-path fallback — are recorded in
[docs/limitations.md](docs/limitations.md) in the four-part form.

## Install

> **Security: run 2.0.1 or later (current: 2.0.3).** Every release
> before 2.0.1 can print the repository password when the repository is
> locked or the password is wrong. Check your logs and rotate if needed:
> [security advisory](docs/security-advisory-2.0.1.md). 2.0.1 also
> changes cron weekday numbering and how systemd timers get their
> secrets, and 2.0.2 refuses `https://` health checks and decodes
> percent-encoded database credentials — read the
> [CHANGELOG](CHANGELOG.md) before upgrading.

Prebuilt binaries ship with every release at
https://github.com/bloopdex/vaultline/releases (checksum-verified
installers, `docs/release/RELEASE-CHECKLIST.md` documents the pipeline):

```sh
# Linux x86_64 — downloads the static musl binary, verifies SHA-256,
# installs to ~/.local/bin/vaultline
sh -c "$(curl -fsSL https://github.com/bloopdex/vaultline/releases/download/v2.0.3/install.sh)"

# or a pinned version / mirror
sh scripts/install.sh 2.0.3
```

```powershell
# Windows x86_64 — same contract, installs under %LOCALAPPDATA%\Programs
powershell -ExecutionPolicy Bypass -File scripts/install.ps1 -Version 2.0.3
```

The only runtime requirement is a restic binary (plus the dump tools a
definition's databases need — docs/cli.md's tool table — and, for `ftp`
storage only, an rclone binary: `apt install rclone`, or
`VAULTLINE_RCLONE_BIN`).

Exit codes: `0` success · `1` operational failure · `2` usage/config error ·
`3` partial · `5` busy · `6` credentials · `7` repository missing · `8`
restic missing or below 0.17.1 — the full table is in
[docs/exit-codes.md](docs/exit-codes.md).
Logs are JSON lines on stderr; stdout carries machine-readable command output.

## Documentation

- [docs/index.md](docs/index.md) — the documentation tree
- [docs/vps.md](docs/vps.md) — VPS setup: SFTP (and FTP/FTPS) storage, scheduling, logs
- [docs/disaster-recovery.md](docs/disaster-recovery.md) — the VPS-disappears runbook
- [docs/adr/](docs/adr/) — architecture decision records
- [docs/architecture.md](docs/architecture.md) — design and crate layout
- [docs/config.md](docs/config.md) — the `vaultline.yml` reference
- [docs/policies.md](docs/policies.md) — named policies (config version 2)
- [docs/migration-3.0.md](docs/migration-3.0.md) — upgrading from 2.x
- [docs/cli.md](docs/cli.md) — commands, exit codes, output contracts
- [docs/security.md](docs/security.md) — the threat model
- [docs/testing.md](docs/testing.md) — the test strategy
- [docs/observability.md](docs/observability.md) — logging and metrics
- [docs/limitations.md](docs/limitations.md) — what is missing and why

## License

MIT — see [LICENSE](LICENSE).
