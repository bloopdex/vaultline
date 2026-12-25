# Policies

A **policy** says when some of an application's components are backed
up, how long their snapshots are kept, and how they are verified. With
policies, one configuration can back up a database every hour and its
uploads every night. Policies need a version 2 configuration
([config.md](config.md#versions)).

## Declaring policies

```yaml
version: 2
application:
  name: shop
  sources:
    files:
      - name: uploads
        paths: ["/srv/shop/uploads"]      # no policy: the default policy
  databases:
    - name: main
      kind: postgresql
      url_env: SHOP_DATABASE_URL
      consistency: { logical: { format: custom } }
      policy: hourly                      # this database is hourly
  storage:
    kind: local
    path: /var/backups/shop
    password_env: RESTIC_PASSWORD_SHOP
  # default_policy: nightly               # optional: the first policy otherwise
  policies:
    - name: nightly
      schedule: "30 2 * * *"
      retention: { keep_daily: 14, keep_weekly: 8 }
      verification: { level: 3, schedule: "0 4 * * 0" }
    - name: hourly
      schedule: "0 * * * *"
      retention: { keep_last: 48, keep_daily: 7 }
      verification: { level: 2 }
  restore:
    steps:
      - restore_database: { database: main }
      - restore_files: { source: uploads, target: /srv/shop/uploads }
```

## Which policy a component belongs to

The rule, in order:

1. the component's own `policy:`;
2. otherwise `default_policy`;
3. otherwise the first policy declared.

Sources (`files`, `git`, `config_refs`), databases and volumes can each
name a policy. Validation refuses a `policy:` or `default_policy` that
names no declared policy, and a policy that ends up with no component.

**Run order:** the default policy first, then the others in declared
order.

## What a policy changes

- **Backups.** Each policy's components are captured into their own
  restic snapshot, tagged `vl-policy=<name>`, whose manifest records the
  policy ([manifest-format.md](manifest-format.md)). `backup run` backs
  up every policy, one snapshot each; `backup run --policy <name>` backs
  up one. When one policy's group fails, the others still run, and the
  run exits 3 (`partial`) naming the failed group.
- **Schedules.** Each policy has its own backup and verification
  schedule. `schedule run` checks each policy against its own newest
  snapshot and its own last verification run, and runs what is due with
  `--policy <name>`. `timer generate` writes one service and timer pair
  per policy and job, named `vaultline-<app>-<policy>[-verify]`.
- **Retention.** `backup prune` plans each policy over that policy's
  snapshots only, with that policy's rules, and every reason names the
  policy (`policy hourly: among the 2 most recent snapshots (keep_last)`). Each decision also has a
  `policy` field, and the text form prints each policy's rules first. Pruning still runs once
  per repository: one `restic forget` and one `restic prune`. The
  preview is exactly what `--apply` forgets.
- **Verification.** `backup verify` uses the level and app checks of the
  snapshot's own policy.
- **Restore.** A snapshot is restored with its own policy's components
  and restore steps. A `wait_healthy` step belongs to the default
  policy.
- **Execution.** Each policy has its own backup time limit, retry rule
  and pre/post hooks ([execution.md](execution.md)). A hook never sees
  a secret of any policy.

## Selecting snapshots

With several policies, `latest` is ambiguous. `restore latest`, `backup
verify latest` and `backup inspect latest` need `--policy <name>`, or
they exit 2 naming the policies. A snapshot named by its id needs no
`--policy`.

## Consistency across policies

Two policies are captured at different times, so restoring both gives
you, for example, a database from 14:00 and uploads from 02:30.
Vaultline does not make policy groups consistent with each other.
Components that must match, such as a database and the files it
refers to, belong in the **same** policy.

## Snapshots made before policies

A 2.x snapshot, and every snapshot made from a version 1 file, belongs
to the policy `default`. `config migrate` names its one policy
`default`, so those snapshots keep their policy. If you rename or remove
a policy, its existing snapshots are kept by `prune` (the reason says
the policy is not declared) and are refused by `restore` and `verify`,
which name the missing policy. `restore --from-engine` still restores
them.

## Not in 3.0

- **Several destinations** per policy (3-2-1 within one run). One
  storage per configuration; use a second configuration or `restic
  copy` for an offsite copy.
- **Consistent restore across groups** at one point in time. Restore
  one policy's snapshot at a time.
