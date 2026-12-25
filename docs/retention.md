# Retention

Each policy says how many snapshots to keep. `vaultline backup prune`
works out, for every snapshot, whether to keep it and why, and with
`--apply` forgets the rest and frees their space. The command reference
is [cli.md](cli.md#vaultline-backup-prune).

## The rules

```yaml
  policies:
    - name: nightly
      retention:
        keep_last: 3
        keep_daily: 7
        keep_weekly: 4
        keep_monthly: 6
        keep_yearly: 1
```

| Field | Keeps |
|---|---|
| `keep_last: N` | the N newest snapshots |
| `keep_daily: N` | the newest snapshot of each of the N newest calendar days |
| `keep_weekly: N` | the newest snapshot of each of the N newest ISO weeks |
| `keep_monthly: N` | the newest snapshot of each of the N newest calendar months |
| `keep_yearly: N` | the newest snapshot of each of the N newest years |

- Days, weeks, months and years are counted in UTC, and only periods
  that have a snapshot count.
- A snapshot kept by any rule is kept, with every rule that kept it.
  A snapshot kept by none is forgotten.
- A missing field is 0. At least one count must be above 0: a policy
  that keeps nothing is refused by validation, because the first prune
  would delete everything.
- Any valid policy keeps the newest snapshot.

The decision is deterministic: the same snapshots give the same plan.

## Per policy

With several [policies](policies.md), each policy's rules apply only to
that policy's snapshots. A nightly policy's `keep_last: 3` never
counts the hourly snapshots. Every reason then starts with the policy
name, and the text output first prints each policy's rules:

```
policy nightly: keep_last 3, keep_daily 7
policy hourly: keep_last 48
```

A snapshot whose policy is no longer in the configuration is kept, with
the reason `policy <name> is not declared in the configuration: kept`.

Pruning still runs once per repository: one `restic forget` and one
`restic prune` for all policies.

## Preview, then apply

```sh
vaultline backup prune            # the plan; nothing changes
vaultline backup prune --apply    # forget and reclaim
```

Without `--apply`, nothing changes. The preview reads the repository's
snapshot list without locking it. It prints one line per snapshot:

```
KEEP	<id>	<time>	<policy>	<reasons>
FORGET	<id>	<time>	<policy>	matched no retention rule — the policy does not keep it
```

then `policy keeps N of M snapshot(s) the repository holds`, and a
line saying what `--apply` would do. The snapshots the preview would
forget are exactly the ones `--apply` forgets.

The reasons:

| Reason | Rule |
|---|---|
| `among the N most recent snapshots (keep_last)` | `keep_last` |
| `newest snapshot of 2026-12-24 (keep_daily)` | `keep_daily` |
| `newest snapshot of week 2026-W52 (keep_weekly)` | `keep_weekly` |
| `newest snapshot of 2026-12 (keep_monthly)` | `keep_monthly` |
| `newest snapshot of 2026 (keep_yearly)` | `keep_yearly` |
| `matched no retention rule — the policy does not keep it` | none: forgotten |

Several reasons are joined with `; `.

### Which snapshots count

The plan covers the snapshots Vaultline recorded and has not forgotten
yet, checked against the repository:

- A recorded snapshot the repository no longer holds (removed with
  `restic forget` outside Vaultline, or lost) prints as `GONE`. It
  holds no retention slot. `--apply` records it as forgotten.
- A snapshot in the repository that Vaultline never recorded is never
  counted and never forgotten.

`--json` gives `plan` (each decision with `snapshot_id`, `policy`,
`timestamp`, `action` and `reasons`), `kept`, `to_forget`, `missing`,
`policies` and `applied` ([json.md](json.md)).

## What `--apply` does

1. Forgets the planned snapshots with `restic forget`, by id. Only ids
   the repository still holds are passed.
2. Removes each forgotten snapshot's L6 rehearsal directory, when the
   configuration declares a rehearsal target.
3. Records the forget in the state file: when, which snapshots, how
   many kept, and whether the space is reclaimed yet. Snapshot records
   themselves are not rewritten.
4. Runs `restic prune` to free the space, with restic's own defaults.

`restic prune` runs only when there is something to reclaim: this run
forgot snapshots, or an earlier one did not finish reclaiming.
Otherwise the output ends `nothing to reclaim (restic prune not run)`.
`restic prune` lists every pack, reads every snapshot's trees and holds
an exclusive lock, so it is never run for nothing.

Running `--apply` again forgets nothing more.

## What prune records

| Where | What |
|---|---|
| history | a `prune-preview` operation for a preview, `prune` for `--apply`; `snapshot_ids` holds the snapshots the plan forgets and the `GONE` ones; `counts` holds `kept`, `forget` and `gone` ([history-format.md](history-format.md#what-is-recorded)) |
| state file | for an apply that forgot something: the time, the forgotten ids, the kept count and `reclaimed` |

```sh
vaultline history --kind prune
```

## Interrupted prune and pending reclaim

If `restic prune` fails or is killed after the forget, the forgotten
snapshots are gone from the repository and recorded, but their space is
not freed yet. Nothing is lost. The error says so:

```
error: 1 snapshot(s) forgotten, 2 kept; 0 rehearsal director(y/ies) removed and recorded,
but reclaiming repository space failed: <restic's reason>. Kept snapshots are untouched;
the next `vaultline backup prune --apply` retries the reclamation
```

The record keeps `"reclaimed": false`. Until it is done:

- `vaultline status` shows WARN with the reason `reclaim-pending`
  ([health.md](health.md#the-health-states));
- a preview mentions it: `An earlier applied prune did not finish
  reclaiming space; --apply retries it.`;
- the next `backup prune --apply` runs `restic prune` again, even when
  it forgets nothing new.

If the failure was a lock left by a crashed run (`the repository is
locked by another restic process`), make sure nothing else uses the
repository, run `vaultline backup unlock`, then prune again. See
[recovering from an interrupted run](cli.md#recovering-from-an-interrupted-run).

## Limits

- `backup list` still shows snapshots a prune forgot
  ([limitations.md](limitations.md#backup-list-shows-snapshots-a-prune-forgot)).
- Partial uploads of an interrupted backup are deleted by the next
  `restic prune` that `--apply` runs, not before.
