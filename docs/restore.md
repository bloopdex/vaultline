# Restore

`vaultline restore` runs the configuration's restore procedure for one
snapshot. This page covers how a restore decides what to write. The
command's flags are in [cli.md](cli.md#vaultline-restore), and recovery
without the state file is in [disaster-recovery.md](disaster-recovery.md).

## How a restore runs

1. **The plan.** Vaultline lists the snapshot (`restic ls`, without a
   repository lock). It maps each snapshot path to its destination,
   using the procedure's targets and the path map. Then it checks every
   destination and decides one action for it:
   - `create`: nothing is there;
   - `overwrite`: a file is there, and `--overwrite` says to replace it;
   - `skip`: a file is there and is kept (`--overwrite if-newer`, and
     the existing file is not older), or the entry is a device, FIFO or
     socket, which is never restored;
   - `conflict`: anything else (see [Conflicts](#conflicts)).
2. **The gate.** A plan with any conflict is refused before anything is
   written. A plan with overwrites is refused unless `--yes` is given
   (exit 2).
3. **Staging.** restic restores the snapshot into an empty staging
   directory, `<target>/.vaultline/<id>/`. A restore with `--source` for
   a file source stages only the selected paths. If restic reports a
   data error, the restore fails and nothing is promoted.
4. **Promotion.** Vaultline copies exactly the plan's entries from
   staging to their destinations:
   - new files are opened create-new;
   - an overwrite writes a temporary file beside the destination and
     renames it over the destination, so a link standing there is
     replaced, never written through;
   - each new file and directory gets the owner and mode the snapshot
     recorded, as restic does. Without root, the owner stays the
     restoring user's (EPERM is ignored), and so does the group unless
     the user belongs to it. A directory's mode is set after its entries
     are written, so a read-only directory still receives them. A
     directory that already exists keeps its owner and mode;
   - setuid, setgid and sticky bits are dropped;
   - symlinks are recreated as symlinks, never followed.

   Just before each entry is written, it is checked again. If the
   destination changed since the plan (a file appeared, say), the
   restore stops with an error and that file is not touched.
5. **The other steps.** `restore_database`, docker volumes and
   `wait_healthy` run as before. Database files are planned (the preview
   shows them) and are never overwritten.

The preview (`--preview`, or its 2.x name `--dry-run`) runs steps 1
and 2 only and writes nothing. The restore computes the same plan, so
with the default policy it cannot write more than the preview showed.

## The overwrite policy

| `--overwrite` | An existing file at a destination |
|---|---|
| `never` (default) | is a conflict: the restore is refused |
| `if-newer` | is replaced when the snapshot's copy has a later modification time, otherwise skipped |
| `always` | is replaced |

Both `if-newer` and `always` need `--yes` when the plan holds at least
one overwrite. Promoted files get the time of the restore as their
modification time.

## Conflicts

A conflict always refuses the restore, under every policy:
- a file exists and the policy is `never`;
- a directory stands where the snapshot has a file, or a file where it
  has a directory;
- a symlink, or a non-directory, stands on the way to the destination
  inside the step's target;
- the destination is inside the state directory or the repository;
- a database file already exists.

## Selective restore

`--source <name>` runs only the steps that restore that source, volume
or database. `wait_healthy` steps are skipped, because they check the
whole application.

`--include <path>` (repeatable, needs `--source`) keeps only the paths
inside the source that equal `<path>` or lie below it. A path must be
relative to the source. An absolute path, a drive letter or a `..`
component is refused (exit 2), and so is a path that matches nothing in
the snapshot.

```
vaultline restore latest --source uploads --include 2026/12 --preview
```

## Destinations Vaultline refuses

These are refused before the restore starts (exit 2):
- `--target` or a procedure destination that is the filesystem root
  (`/`, `C:\`);
- either one inside the state directory or inside a local repository;
- a `--target` inside a backed-up file source, because the next backup
  would capture the staging area.

A destination that equals a source is allowed: that is an in-place
restore. With the default policy it is refused as soon as any file
already exists there.

## Preview output

The text form lists the steps, the counts, and then each conflict,
overwrite and skip (the first 50 of each):

```
restore preview for snapshot demo-1798161311-1bde48f4 (68ae0bad3a87…), overwrite policy never:
  restore_files: source "uploads" → /srv/app/restored/uploads
  restore_database: database "appdb" → "/srv/app/restored/app.db"
files: 2 to create, 0 to overwrite, 0 to skip, 1 conflict(s); 8203 byte(s) to write
conflicts (the restore refuses while any remain):
  /srv/app/restored/uploads/hello.txt: exists (see --overwrite)
(preview: nothing was written)
```

With `--json`, the document (`vaultline.restore/1`) holds:
- `application`, `snapshot`, `engine_snapshot`, `policy`;
- `overwrite`: the policy;
- `steps`: the procedure steps selected;
- `files`: `create`, `overwrite`, `skip` and `conflict` counts, and
  `bytes` to write (directories to create are not counted);
- `changes`: one entry per destination, `{action, kind, path, size,
  reason?}`, where `kind` is `file`, `dir`, `symlink` or `other`.

A restore's `--json` report holds the same fields, plus
`files_restored`, `databases_restored`, `volumes_restored`,
`duration_ms` and `level_reached`. A refused restore's error document
holds them too, so a script can see every conflict.

## History

A preview is recorded as `restore-preview` and a restore as `restore`
([history-format.md](history-format.md)). Both record:
- the snapshot id;
- `counts`: `create`, `overwrite`, `skip`, `conflict`, `bytes`;
- `reasons`: `overwrite: <policy>`, then `source: <name>` and each
  `include: <path>` for a selective restore, then the first five
  conflicts.

`--verify` records `level_reached` 5 when a restored SQLite copy passed
`integrity_check`. Otherwise no level is recorded: restoring files is
not the L4 comparison against the live files.

## The guarantees and their tests

| Guarantee | Test |
|---|---|
| A snapshot symlink cannot escape the target | `malicious_symlink_does_not_escape` (hardening), `promotion_never_writes_through_a_dangling_symlink`, `a_symlink_in_the_destination_tree_is_never_written_through` (unix) |
| Promotion never overwrites by default | `from_engine_never_overwrites_existing_files`, `restore_refuses_to_overwrite_existing_files`, `a_conflict_refuses_the_procedure_restore_before_any_promotion` |
| setuid, setgid and sticky bits are masked | `promotion_drops_setuid_setgid_and_sticky_bits` (unix) |
| Owners and directory modes are kept, by both restore paths | `restores_keep_the_recorded_owner_and_directory_modes` (unix) |
| A symlinked source root is refused | `promotion_refuses_a_symlinked_source_root`, `a_symlinked_or_missing_root_is_refused` |
| `..` and absolute `--include` paths are refused | `include_paths_are_validated`, `include_paths_stay_inside_the_source` |
| The destination may not be `/`, the state directory or the repository | `the_destination_may_not_be_root_state_repository_or_a_source` |
| `--overwrite` without `--yes` refuses when the plan shows overwrites | `overwrite_always_requires_yes_and_is_recorded` |
| A partial restore promotes nothing | `a_corrupted_repository_fails_the_restore_and_promotes_nothing` |
| The preview's file set equals the executed file set | `the_preview_lists_conflicts_and_the_restore_promotes_exactly_its_file_set`, `selective_restore_promotes_only_the_included_path`, `execution_writes_the_plan_and_stops_when_the_destination_changed` |

## Not in 3.0

- Docker volumes and server databases (PostgreSQL, MySQL, MariaDB) are
  not in the plan. They restore through a container or their own tool,
  and the docker volume path keeps its own no-overwrite check.
- `restore --from-engine` keeps the 2.x behavior: no plan, no
  `--overwrite`, and an existing file stops it part-way.
- Recovery drills (a scheduled L6 rehearsal recording its duration) are
  not implemented.
- See also [limitations.md](limitations.md#the-restore-plan-is-checked-twice-not-locked).
