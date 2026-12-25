# The snapshot manifest

From 3.0, every snapshot Vaultline takes describes itself. Losing the
host and its state directory therefore no longer loses the knowledge of
what each snapshot holds and how to restore it. The design record is
[DECISIONS §2](3.0/VAULTLINE-3.0-DECISIONS.md).

## Where it is

- **Inside the snapshot.** The file `.vaultline/manifest.json` sits in a
  staging directory that joins the backup. It is encrypted,
  deduplicated, verified by `restic check` and forgotten together with
  its snapshot, like everything else restic stores.
- **Its path in the snapshot** is the staging directory's absolute path
  on the backup host: `<state_dir>/manifest-stage/<app>/<policy>/.vaultline/manifest.json`,
  the same on every run so that restic finds the previous snapshot as
  the parent and skips unchanged files. On Windows it is restic's form,
  `/C/Users/…/.vaultline/manifest.json`. The `vl-manifest` tag records
  it. The staging directory is removed when the run ends.

## Tags

| Tag | Value |
|---|---|
| `vaultline` | marks a Vaultline 3 snapshot |
| `vl-format=1` | the manifest schema number |
| `vl-app=<name>` | the application |
| `vl-id=<id>` | Vaultline's snapshot id (also in the manifest) |
| `vl-policy=<name>` | the [policy](policies.md) whose components the snapshot holds (`default` for a version 1 configuration) |
| `vl-manifest=<path>` | the manifest's path inside the snapshot |

restic splits a tag value at commas. A manifest path containing a comma
is therefore not tagged, and `state rebuild` finds the manifest by
walking the snapshot tree instead.

## Schema `vaultline.manifest/1`

One compact JSON object followed by a newline:

| Field | Meaning |
|---|---|
| `schema` | `"vaultline.manifest/1"` |
| `vaultline_version` | the binary that wrote it |
| `id` | Vaultline's snapshot id, equal to the `vl-id` tag |
| `application` | equal to the `vl-app` tag |
| `policy` | the policy name |
| `started_at` | when the backup run started (RFC 3339, UTC) |
| `source_manifest` | every source with its kind, and the captured path where recorded (volumes) |
| `database_metadata` | per database: engine, mechanism, dump format, the dump's path in the snapshot |
| `configuration_metadata` | a redacted note, names only |
| `restore_metadata` | what the snapshot can reconstruct |

It deliberately leaves out what is only known after restic finishes:
the engine's snapshot id, the completion time, unreadable items and
verification results. `state rebuild` takes the id and the time from the
engine's listing. Completeness and verification start as *unknown* and
*L1*.

**Evolution.** Within `/1`, fields are only added. A reader refuses
another schema number as `unsupported`, and carries on with the other
snapshots.

## What it never contains

No secret value, ever: no password, no key, no URI userinfo, no
environment variable value, and no command output. It holds the same
names, kinds, paths and ids as the host state. Paths are also recorded
by restic itself. A test backs up with a hostile password (quotes,
backslash, `%`, `@`, `:`, a space) and checks that no raw, JSON-escaped
or percent-encoded form of it appears in the manifest, the state or the
command output.

## Read-back

After each backup, Vaultline runs `restic dump <snapshot> <manifest
path>` and compares the bytes with what it wrote.

- **On success,** the `--json` document of `backup run` shows
  `"manifest": {"verified": true}`.
- **On failure,** the backup exits **3**, with the category
  `manifest-unverified`. The snapshot is still recorded, because it
  holds your data. Only its self-description is in doubt.

## Discovery (`state rebuild`)

1. `restic snapshots --json --tag vaultline,vl-app=<app>`.
2. For each snapshot, `restic dump` of the `vl-manifest` path.
3. Without that tag, or when the dump fails, walk the tree
   (`restic ls`) for the path ending in `/.vaultline/manifest.json`.
   This costs about 0.5–0.8 s per 2000 files.
4. Check that the manifest's `application` and `id` match the tags.

Each snapshot ends as `restored`, `orphaned`, `corrupt` or
`unsupported` ([cli.md](cli.md#vaultline-state-rebuild)).

## 2.x snapshots

2.x snapshots have no tags and no manifest. Retagging them is unsafe:
`restic tag` rewrites the snapshot under a new id. They stay restorable
through the existing state file, or as a whole engine snapshot with
`restore --from-engine`
([disaster-recovery.md](disaster-recovery.md)).
