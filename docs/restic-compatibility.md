# restic compatibility

Vaultline does not store your data itself. restic does the backup,
deduplication, compression and encryption, and Vaultline runs it. This
page says which restic versions work and what Vaultline expects from
them. The decision record is
[DECISIONS §9](3.0/VAULTLINE-3.0-DECISIONS.md#9-restic-compatibility-final).

## The floor: 0.17.1

Vaultline 3 needs **restic 0.17.1 or newer**.

It finds restic through `VAULTLINE_RESTIC_BIN`, else `restic` on
`PATH`, and reads the first line of `restic version` once per run. A
version below 0.17.1, or a line it cannot read, is refused with exit 8
(category `dependency`) before anything touches the repository:

```
error: restic 0.16.4 is too old: Vaultline 3 needs restic 0.17.1 or newer. Install the official static binary from https://github.com/restic/restic/releases or run `restic self-update` (distribution packages such as Ubuntu 24.04's 0.16.4 are too old); Vaultline 2.0.x still supports older restic
```

Development builds such as `restic 0.18.0-dev` are read by their
number. `vaultline doctor` runs the same check and reports it as its
`restic` check.

Vaultline 2.0.x still supports older restic, 0.16.4 included.

## Versions tested in CI

| restic | Where | What runs |
|---|---|---|
| 0.17.1 | Ubuntu, pinned release binary | the full test suite |
| 0.18.1 | Ubuntu, the distribution package on the runner | the full test suite |
| 0.20.0 | Ubuntu and Windows, pinned release binaries | the full test suite |
| 0.16.4 | Ubuntu, pinned release binary | only `installed_restic_below_the_floor_is_refused`: the real binary must be refused with exit 8 |

Each pinned binary is checked against its release checksum before use
(`.github/workflows/ci.yml`). Other versions at or above 0.17.1 are
accepted, but not tested.

## Ubuntu 24.04

`apt install restic` on Ubuntu 24.04 gives 0.16.4, which Vaultline 3
refuses. Install upstream restic instead:

- the official static binary from
  [github.com/restic/restic/releases](https://github.com/restic/restic/releases)
  (check it against the release's `SHA256SUMS`), or
- `restic self-update`, which the error message also names.

To use a restic that is not first on `PATH`, set
`VAULTLINE_RESTIC_BIN` to its path.

## Why 0.17.1

The 3.0 probes ran real restic binaries
([probes/RESTIC-PROBES.md](3.0/probes/RESTIC-PROBES.md)). They found:

- `restic restore --dry-run` exists from 0.17;
- from 0.17, restic handles SIGTERM like SIGINT and removes its lock.
  0.16.4 is killed by SIGTERM and leaves a stale lock, so a stopped
  systemd unit could block the next run;
- restic 0.17.1 and newer document the exit codes Vaultline
  classifies failures by (below).

Nothing found needs 0.18.

## What Vaultline relies on

**Commands.** Vaultline runs `version`, `init`, `backup`, `snapshots`,
`ls`, `dump`, `restore`, `check`, `forget`, `prune`, `unlock`, `list
locks` and `cat lock`. Reads that must not lock the repository (the prune preview, the
`status` listing, the restore plan, manifest reads) use `--no-lock`.

**Exit codes, not messages.** A failure is classified by restic's exit
code:

| restic exit | Vaultline category | Vaultline exit |
|---|---|---|
| 3 (backup could not read some source files) | `partial` | 3 |
| 10 (repository does not exist) | `repository-missing` | 7 |
| 11 (repository is locked) | `lock-busy` | 5 |
| 12 (wrong password) | `credentials` | 6 |
| anything else | `operational` | 1 |

restic's message is shown to you, but never decides the outcome. One
exception: `restic init` on an existing repository exits 1 with
"already exists", and restic has no code for it, so `init` treats that
message as success ([DECISIONS §4](3.0/VAULTLINE-3.0-DECISIONS.md)).

An interruption is decided by Vaultline itself, because restic's exit
code after a signal differs between versions (1 on 0.17.1 and 0.18.1,
130 on 0.20.0). The full code table is in [exit-codes.md](exit-codes.md).

**JSON output.** `backup`, `snapshots` and `ls` are read through
`--json`.
Unknown lines and fields are ignored. A missing or malformed backup
summary is an operational failure.

**Secrets.** The repository password reaches restic as
`RESTIC_PASSWORD` in its environment, never on its command line. Other
`RESTIC_*` variables, except a short list of tuning variables, are
removed from its environment
([execution.md](execution.md#the-child-environment)).

**Locks.** `vaultline backup unlock` runs `restic unlock`, never
`--remove-all`, so restic decides which locks are stale
([cli.md](cli.md#vaultline-backup-unlock)).

## Repositories

Snapshots written by Vaultline are ordinary restic snapshots. You can
list and restore them with restic alone, and `vaultline restore
--from-engine` restores one without the state file
([disaster-recovery.md](disaster-recovery.md)).
