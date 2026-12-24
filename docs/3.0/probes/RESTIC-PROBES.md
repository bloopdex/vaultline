# restic probes for the 3.0 design

*Recorded 2026-12-24 · evidence for research open question 4 and for
D-5, D-8 and D-9*

These are observations of real restic binaries, not of documentation.
Each case below names the command, the observed exit code and output,
what it means, and what it changes in the design.

## Setup

- **Binaries:** official release builds, checksum-verified against the
  release `SHA256SUMS` (pins in
  [restic-probes.workflow.yml](restic-probes.workflow.yml)):

  | Version | `restic version` |
  |---|---|
  | 0.16.4 | `restic 0.16.4 compiled with go1.21.6 on linux/amd64` (Ubuntu 24.04's package version) |
  | 0.17.1 | `restic 0.17.1 compiled with go1.23.1 on linux/amd64` (proposed floor) |
  | 0.18.1 | `restic 0.18.1 compiled with go1.25.1 on linux/amd64` (ubuntu-latest's package) |
  | 0.20.0 | `restic 0.20.0 compiled with go1.27.4 on linux/amd64` (Windows CI pin) |

- **Runner:** GitHub-hosted `ubuntu-latest`. Every repository is a
  local directory in a scratch dir. No network service is involved.
- **Script:** [restic-3.0-probes.sh](restic-3.0-probes.sh), run on the
  `probe/restic-3.0` branch, commit `943e1a0`.
- **Runs:** two complete runs gave identical exit codes, lock states
  and restore plans for every version:
  - 51647640063, at `35819ac`. Its forget-by-id cases are void,
    because `jq` is missing on the image.
  - 51648303664, at `943e1a0`, with ids extracted by `grep`.
- **Fixtures:** [fixtures/](fixtures/), one directory per version,
  from run 51648303664. For each case there are `<case>.cmd` (argv),
  `.stdout`, `.stderr` and `.exit`.
  - The signal cases also have `.seconds_to_exit`, `.hung`, and
    `.after-*` (snapshots, locks and `check` afterwards).
  - Redaction: the repository password is a throwaway value set in the
    environment. It never appears on argv or in any output; this was
    checked by grep.
  - The 1.5 GiB backups' JSON status streams are trimmed to their first
    and last two lines. The full streams are in the run artifacts.

## 1. A signal during a backup

The command is
`restic -r <repo> backup <dir with a 1.5 GiB random file> --json`.
The script sends SIGTERM or SIGINT 4 s in, at 35–57 % done. It then
waits up to 60 s for an exit, and SIGKILLs a process that is still
alive.

| Version | SIGTERM exit | SIGINT exit | Time to exit | Lock left | `check` after | Snapshot |
|---|---|---|---|---|---|---|
| 0.16.4 | **143** (killed by the signal, no handler) | 130 | ≤ 1 s | **SIGTERM: yes, stale** | **SIGTERM: exit 1** ("repo already locked … the `unlock` command can be used to remove stale locks"); SIGINT: exit 0 | none |
| 0.17.1 | **1** (`Fatal: unable to save snapshot: context canceled`) | 1 | ≤ 1 s | no | exit 0 | none |
| 0.18.1 | **1** (same, as JSON `exit_error` `code: 1`) | 1 | ≤ 1 s | no | exit 0 | none |
| 0.20.0 | **130** (JSON `exit_error` `code: 130`) | 130 | ≤ 1 s | no | exit 0 | none |

Each version ≥ 0.17 prints `signal terminated received, cleaning up`
(or `signal interrupt …`) to stderr first.

**Interpretation.**
- From 0.17, restic handles SIGTERM like SIGINT. It cancels, removes
  its lock, writes no snapshot, and leaves a repository that passes
  `check`.
- 0.16.4 handles only SIGINT. SIGTERM kills it and leaves a stale
  lock.
- The exit code for a handled signal is **not stable**: 1 on 0.17.1
  and 0.18.1, 130 on 0.20.0. On 0.17.1 and 0.18.1 it is
  indistinguishable from any other fatal error.

**Design consequences.**
- **D-9:** Vaultline must not read "interrupted" from restic's exit
  code. Its outcome comes from Vaultline's own knowledge that it, or
  its parent, sent the signal. 130 from restic is accepted as a
  further sign of an interruption, never as the only one. The
  exit-code list in D-9 is corrected below.
- **D-5:** with restic ≥ 0.17 a cancelled backup needs no stale-lock
  handling, as long as restic exits within the grace period.
- **2.0.x (released):** with 0.16.4, a systemd stop, which sends
  SIGTERM to the whole unit, leaves a stale lock. `vaultline backup
  unlock` (2.0.1) is the recovery. This is recorded in the 2.0.x
  limitations.

## 2. A signal while restic waits on input

The command is
`restic -r <repo> backup --stdin --stdin-filename held`, with stdin a
FIFO whose writer stays open. restic therefore blocks reading it. The
script sends the signal after 3 s.

| Version | Result |
|---|---|
| 0.16.4 | SIGTERM: exit 143 at once, **stale lock**. SIGINT: exit 130 at once, no lock. |
| 0.17.1, 0.18.1, 0.20.0 | Prints `… received, cleaning up`, then **does not exit within 60 s** (`.hung`). After SIGKILL: exit 137, **no lock left**, no snapshot. |

**Interpretation.** restic ≥ 0.17 removes its lock as soon as it is
cancelled, but a blocking read on stdin is not interrupted, so the
process never exits. This is the situation of a dump piped into restic
(`--stdin`, `--stdin-from-command`) whose producer stalls.

**Design consequences.**
- **D-5:** the grace period followed by SIGKILL is required, not
  defensive. It also matters for which process is signalled first:
  - on cancellation, close (or kill) the producer of restic's stdin
    before signalling restic;
  - then signal restic;
  - then wait out the grace period;
  - then kill.

  Whether closing the writer alone lets restic exit cleanly was **not
  probed**. It is a Phase 3 test, not an assumption.
- Because the lock is already gone when the kill comes, a kill after
  the grace period does not leave a stale lock on ≥ 0.17. The probe
  showed this only for the stdin case.

## 3. `forget <ids> --json`

A repository with three snapshots, S1, S2 and S3, forgotten in order.

| Case | 0.16.4 | 0.17.1 | 0.18.1 | 0.20.0 |
|---|---|---|---|---|
| `forget --json S1` (exists) | 0, removed | 0, removed | 0, removed | 0, removed |
| `forget --json S1` again (already removed, full id) | 0 (stderr: load retries, then `Ignoring "<id>": failed to load snapshot`) | 0 (stderr `Load(…) failed`) | 0 | **1** |
| `forget --json deadbeef` (unknown prefix) | 0, `Ignoring "deadbeef": no matching ID found` | 0, same | 0, same | **1**, `exit_error`: `no matching ID found for prefix "deadbeef"` |
| `forget --json 'not-an-id!'` (invalid) | 0, `Ignoring …` | 0 | 0 | **1** |
| `forget --json S2 deadbeef` (known + unknown) | 0, **S2 removed** | 0, **S2 removed** | 0, **S2 removed** | **1, S2 NOT removed** |
| `forget --json --keep-last 1 --dry-run` (policy) | 0, JSON plan | 0, JSON plan | 0, JSON plan | 0, JSON plan |

In every version, **stdout is empty for a forget by id.** `--json`
emits a document only for policy-based forgets (the keep and remove
groups).

**Interpretation.**
- A forget by id gives no machine-readable result on any version.
- Up to 0.18.1, unknown or invalid ids are ignored with exit 0, and
  the known ids are forgotten.
- 0.20.0 refuses the whole command with exit 1 when any id is unknown,
  and forgets nothing.

The two behaviors are opposite, and both are stable within their
versions.

**Design consequences.**
- **D-4 and D-9:**
  - Vaultline must not infer from `forget <ids>` which snapshots were
    removed.
  - It re-lists snapshots after the forget (`snapshots --json`) and
    compares.
  - It passes only ids that it has just listed under its own lock.
- An exit 1 from `forget` on ≥ 0.20 means that nothing was forgotten.
  On older versions an exit 0 does not prove that every id was
  forgotten.
- 2.0.x builds its forget list from a fresh listing, so the
  difference matters only when another client removes a snapshot
  between the listing and the forget.

## 4. `restore --dry-run --json`

The source holds:
- `a.txt` and `b.txt`;
- `sub/c.txt`;
- an empty directory;
- the symlink `link-to-a`.

There are three targets:
- an empty target;
- a populated target, after a real restore followed by these changes:
  `a.txt` changed, `b.txt` removed, `extra.txt` added;
- a selective restore with `--include <src>/sub`.

| Case | 0.16.4 | 0.17.1, 0.18.1, 0.20.0 |
|---|---|---|
| Any `--dry-run` | **exit 1, `unknown flag: --dry-run`** | exit 0 |
| Empty target, `--json` | – | one `summary` line: `total_files 9, files_restored 9, bytes_restored 20` |
| Empty target, `--json -vv` | – | one `verbose_status` per item (`action: restored`, `item`, `size`), then the summary |
| Target after a dry run | – | **not created** (`ls`: no such file) |
| Populated, `--overwrite if-changed` | – | `a.txt` **updated**, `b.txt` restored, `sub/c.txt` **unchanged**; summary `files_skipped 1` |
| Populated, `--overwrite never` | – | `a.txt`, `c.txt` and `link-to-a` **unchanged**, `b.txt` restored; `files_skipped 3` |
| Populated, `--delete` | – | as if-changed, plus `extra.txt` **deleted** |
| Missing snapshot `deadbeef` | – | exit 1, `Fatal: failed to find snapshot: no matching ID found …` (JSON `exit_error` on 0.18+) |
| Real run, if-changed | – | the same actions as its dry run; `a.txt` holds the snapshot content afterwards |

**Version differences within ≥ 0.17.**
- The `deleted` item path is snapshot-relative on 0.17.1 and 0.18.1
  (`/…/rsrc/extra.txt`). On 0.20.0 it is the full path inside the
  target (`/…/t2/…/rsrc/extra.txt`).
- 0.20.0 adds `files_deleted` to the summary; 0.17.1 has no deletion
  count.
- Directories are always reported as `restored`, even when they exist
  (their metadata is reapplied).
- On a populated target the symlink is `restored` under `if-changed`
  and `unchanged` under `never`.

**Adequacy for `restore --preview` (D-8).** It is adequate on ≥ 0.17,
with these limits:
- The per-file actions (`restored`, `updated`, `unchanged`, `deleted`)
  are what a preview needs. They match the real run, and the dry run
  writes nothing, not even the target directory.
- The preview needs `-vv`. Without it only the summary is printed.
- Counting a preview must treat the `deleted` path format and the
  missing `files_deleted` as version-dependent. Count from the
  `verbose_status` lines, not from the summary.
- "Overwrite" in the D-8 sense is `action: updated`. `restored` on an
  existing directory is not a conflict.
- 0.16.4 has no preview at all, which is consistent with the 0.17.1
  floor.

## 5. Locating an in-snapshot manifest (D-1)

Script: [`restic-manifest-probe.sh`](restic-manifest-probe.sh). Linux
CI run 51658682025 (0.16.4, 0.17.1, 0.18.1, 0.20.0) and a local Windows
run (0.20.0). Fixtures: `fixtures/<version>/manifest/` and
`fixtures/0.20.0-windows/manifest/` (user and host names anonymized;
`ls-full.stdout` truncated to 20 lines).

The probe stages `.vaultline/manifest.json` in a fresh temp directory,
backs that directory up next to 2000 small files, and then tries to
find and read the manifest again.

| Question | 0.16.4 | 0.17.1 | 0.18.1 | 0.20.0 | 0.20.0 Windows |
|---|---|---|---|---|---|
| The manifest's snapshot path | `/tmp/tmp.*/stage.*/.vaultline/manifest.json` | same | same | same | `/C/Users/user/AppData/Local/Temp/tmp.*/stage.*/.vaultline/manifest.json` |
| A `vl-manifest=<path>` tag survives `backup --tag` | yes | yes | yes | yes | yes |
| `restic dump <id> <path>` returns identical bytes | yes, exit 0 | yes | yes | yes | yes |
| `dump` of a missing path | exit 1 | exit 1 | exit 1 | exit 1 | exit 1 |
| `dump` of a missing snapshot | exit 1 | exit 1 | exit 1 | exit 1 | exit 1 |
| `ls --json <id>` (whole tree), wall time | 470 ms | 700 ms | 694 ms | 698 ms | 800 ms |
| `ls --json <id> <stage dir>` (filtered), wall time | 470 ms | 696 ms | 687 ms | 680 ms | 760 ms |
| `--tag vl-x=a,b` is stored as | `["vl-x=a","b"]` | same | same | same | same |

Findings:
- The snapshot path of a staged file is its absolute host path, under
  a random temp directory. On Windows restic writes it in its own
  `/C/...` form. It cannot be guessed, so it must be recorded.
- A tag can carry that path, and `restic dump` reads the file back
  byte for byte on every probed version, Windows included.
- Listing is not a usable discovery mechanism: a filtered `ls` costs
  the same as a full one, because restic walks the whole tree. It
  grows with the snapshot's file count.
- **A comma inside a `--tag` value splits it into two tags.** A
  manifest path with a comma cannot be carried by a tag.

**Adequacy for D-1.** Discovery by tag plus `dump` is adequate on
every probed version. The comma case and a lost tag need the `ls`
scan as a fallback. Both are rare and both are only on the
`state rebuild` path, where the extra second per snapshot is
acceptable.

## What these probes do not show

- Behavior on Windows (no signals; `restic.exe` termination). Probes
  1–4 ran on Linux only; probe 5 also ran on Windows.
- A signal during `prune`, `check` or `restore` (only `backup` was
  probed).
- Whether closing restic's stdin after a cancellation lets it exit
  cleanly.
- Remote backends (SFTP, S3, rclone); lock cleanup there involves
  network calls.
- Versions between the four tested.
