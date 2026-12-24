# Upgrading from 2.x to 3.0

Vaultline 3.0 reads your 2.x configuration and state unchanged, so
scheduled jobs keep working the moment the binary is replaced. This
guide covers the configuration. Each later 3.0 change adds its own
section here.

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

## Rolling back to 2.x

2.x refuses a version 2 configuration (exit 2, `invalid YAML
configuration: unknown field: version`; CI runs the released 2.0.3
binary against a version 2 file), so a downgrade fails loudly instead of
misreading the file. To go back:

1. reinstall the 2.x binary;
2. put the original back: `mv vaultline.yml.v1.bak vaultline.yml`.

Snapshots written by 3.0 are ordinary restic snapshots: 2.x can restore
them with `restore --from-engine`. They also hold the
`.vaultline/manifest.json` staging directory, which a `--from-engine`
restore writes into the target with the data.
