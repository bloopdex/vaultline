# Upgrading from 2.x to 3.0

Vaultline 3.0 reads your 2.x configuration and state unchanged, so
scheduled jobs keep working the moment the binary is replaced. This
guide covers the configuration and the state file. Each later 3.0
change adds its own section here.

## 1. Check that restic is new enough

3.0 needs restic **0.17.1 or newer** and refuses older versions with
exit 8 ([restic compatibility](3.0/VAULTLINE-3.0-DECISIONS.md#9-restic-compatibility-final)).
Ubuntu 24.04 ships 0.16.4: install the official static binary, or run
`restic self-update`.

## 2. Replace the binary and keep going

A version 1 configuration (no `version:` line) is read as one policy
named `default`. Every run prints a warning on stderr:

```
vaultline.yml is a version 1 (Vaultline 2.x) configuration: Vaultline 3
reads it unchanged, as one policy named "default". Run `vaultline config
migrate --config vaultline.yml` to convert it to version 2
```

Version 1 is supported throughout 3.x.

## 3. Migrate the configuration

```
vaultline config migrate --config vaultline.yml          # preview: diff + document, nothing written
vaultline config migrate --config vaultline.yml --check  # exit 0: lossless
vaultline config migrate --config vaultline.yml --write  # writes; keeps vaultline.yml.v1.bak
```

- The top-level `schedule`, `retention` and `verification` move into
  `policies:` as one policy named `default`, and `version: 2` is added.
  Nothing else changes, and the result is checked to load to exactly the
  same application.
- **Comments are not kept.** The new file is generated. Copy any comment
  you need from `vaultline.yml.v1.bak`.
- `--write` refuses when `vaultline.yml.v1.bak` already exists, so an
  earlier backup is never overwritten.
- Keep the policy name `default`: snapshots made before the migration
  belong to it ([policies.md](policies.md#snapshots-made-before-policies)).

After migrating you can split components into more policies
([policies.md](policies.md)). Regenerate the systemd units afterwards
(`vaultline timer install`): with several policies there is one pair per
policy.

## 4. The state file

The first 3.0 command that writes the state (for example `backup run`, `backup
verify`, `backup prune --apply`, `state rebuild`, the verification
bookkeeping of `schedule run`):
- copies the 2.x `state.json` to `state.json.v1.bak`, once (an existing
  backup is never overwritten);
- writes `state.json` with `"version": 2`. The fields are the same.

Any 3.0 command that records an operation also seeds the history from
the 2.x state, once: the newest snapshot of each policy, the last
scheduled verification and the last applied prune become `imported`
records ([history-format.md](history-format.md#from-a-2x-state)).

Nothing needs doing by hand.

## 5. Time limits, signals and the child environment

3.0 bounds and cleans up the programs it runs
([execution.md](execution.md)). Three changes can affect a working 2.x
setup:

- **Quiesce commands and app checks now stop after 10 minutes**
  (exit 9, `timeout`). In 2.x they ran without a limit. Set `timeout`
  on the quiesce rule or the app check when one needs longer. restic
  and the database dumps still run without a limit unless you set one.
- **Fewer variables reach restic and rclone.** Every `RESTIC_*` and
  `RCLONE_*` variable outside a short list of tuning variables is
  removed, and so are the AWS key variables (Vaultline sets the ones it
  needs). In 2.x only `RESTIC_PASSWORD_FILE` and
  `RESTIC_PASSWORD_COMMAND` were removed. If you relied on another
  `RESTIC_*` or `RCLONE_*` setting, move it into the configuration;
  the tuning variables that still pass are listed in
  [execution.md](execution.md#the-child-environment).
- **SIGTERM and Ctrl-C end a command with exit 130** after stopping its
  program and cleaning up. In 2.x the process ended at once, without
  cleanup.

Retries and hooks are new and off unless a policy declares them.

## 6. `status` exits with the health

`vaultline status` now exits 10, 11 or 12 when the application's health
is WARN, FAIL or UNKNOWN ([health.md](health.md)). In 2.x it exited 0
whenever it could read its files. A monitoring script that treated any
non-zero exit as "status is broken" now sees the health instead:
- 11 (FAIL) means a backup or verification failed, or backups stopped;
- 12 (UNKNOWN) right after the upgrade means no backup is recorded yet
  for a policy.

The 2.x `--json` fields are unchanged; a `health` object is added.

## 7. Restore plans before it writes

- `restore --dry-run` is now `restore --preview` (`--dry-run` still
  works). It shows what each destination would get (create, overwrite,
  skip, conflict), so it now needs restic and the repository, takes the
  state lock, and is recorded as `restore-preview`. In 2.x it printed
  the steps without touching the repository.
- A restore whose destination already holds one of its files is
  refused **before anything is restored**. In 2.x it failed at that
  file, part-way, after promoting the earlier ones. The message still
  starts with `refusing to overwrite existing file`. `--overwrite
  if-newer|always` with `--yes` replaces files instead
  ([restore.md](restore.md)).
- A restore target that is `/`, inside the state directory, inside a
  local repository, or inside a backed-up source is refused (exit 2).
  The default target `./vaultline-restore` is therefore refused when the
  current directory is inside a backed-up source: pass `--target`.
- `restore --json` keeps its 2.x fields and adds the plan (`overwrite`,
  `files`, `changes`, and more).
- `backup prune` text lines gain a column, the deciding policy, between
  the time and the reasons, and start with one `policy <name>: <rules>`
  line per policy. Scripts that split on tabs and read the reasons as
  the fourth field need updating.

## Rolling back to 2.x

2.x refuses what 3.0 writes, so a downgrade fails loudly instead of
misreading a file. CI runs the released 2.0.3 binary against both:
- a version 2 configuration: exit 2, `invalid YAML configuration:
  unknown field: version`;
- a version 2 state: `state file … has version 2, this build supports
  version 1`.

To go back:

1. reinstall the 2.x binary;
2. put the original configuration back: `mv vaultline.yml.v1.bak
   vaultline.yml`;
3. put the original state back: `mv state.json.v1.bak state.json` in
   the state directory.

Snapshots made by 3.0 after the upgrade are not in that state. 2.x can
still restore them with `restore --from-engine`. The `history/`
directory is unknown to 2.x and can stay or be deleted.

CI runs this whole path with the released 2.0.3 binary and real
restic (`tests/upgrade.rs`): 2.0.3 backs up; 3.0 reads that state,
restores the 2.0.3 snapshot, migrates the configuration and backs up;
2.0.3 refuses the 3.0 files; after the three steps above, 2.0.3 lists
its own snapshot, backs up again, and restores the 3.0 snapshot with
`--from-engine`.

Snapshots written by 3.0 are ordinary restic snapshots: 2.x can restore
them with `restore --from-engine`. They also hold the
`.vaultline/manifest.json` staging directory, which a `--from-engine`
restore writes into the target with the data.
