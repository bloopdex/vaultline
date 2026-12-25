# Credentials

Vaultline needs secrets: the repository password, S3 keys, an FTP
password and database connection strings. None of them is ever written
in the configuration file. The file names where each one comes from,
and Vaultline reads it at run time.

## The four sources

Each secret field takes **exactly one** of four sources. `<name>` is
`password`, `access_key`, `secret_key` or `ftp_password` under
`storage`, or `url` under a server database.

| Field | Where the value comes from |
|---|---|
| `<name>_env: VAR` | the environment variable `VAR` |
| `<name>_credential: id` | the systemd credential `id`: the file `$CREDENTIALS_DIRECTORY/id`, which systemd creates for a unit with `LoadCredential=id` (systemd 247 or newer) |
| `<name>_file: /abs/path` | the file at that absolute path. On unix it must belong to the user running Vaultline and give no access to group or others (`chmod 600`); otherwise it is refused (exit 6). On Windows the file's ACL is not checked |
| `<name>_command: [argv]` | the standard output of the command, run without a shell, with a 30-second limit |

```yaml
storage:
  kind: local
  path: /var/backups
  password_file: /etc/vaultline/restic-password   # or one of:
  # password_env: RESTIC_PASSWORD_SHOP
  # password_credential: restic-password
  # password_command: [pass, show, backup/shop]
```

- **One source per secret.** Two sources for the same secret are a
  validation error (exit 2) naming both fields. Vaultline never chooses
  between sources, so which value is in use is never in doubt.
- A final line break is removed from a file, a credential or a
  command's output (`echo` adds one). Nothing else is trimmed. An empty
  value is an error.
- Each secret is read at most once per run. A command's output is kept
  in memory only.
- The value reaches restic exactly as before: `RESTIC_PASSWORD` (or
  the S3, FTP and database variables) in the child's environment only.
  Every other `RESTIC_*` and `RCLONE_*` variable, the `RESTIC_PASSWORD_*`
  ones included, is removed from every child's environment
  ([execution.md](execution.md#the-child-environment)).
- `storage.region` is not a secret. It stays an environment variable
  name.

## When a source fails

The run stops with exit 6 (`credentials`). The message names the
source (the variable name, the credential name, the file path or the
command's program) and never the value:

```
error: environment variable RESTIC_PASSWORD_SHOP (application.storage.password) is not set — export it before running vaultline
error: refusing the secret file /etc/vaultline/pw (application.storage.password): its mode 644 lets group or others in; run `chmod 600` on it
error: the command pass (application.storage.password) failed with exit code: 1: [redacted] | gpg: decryption failed
```

A failing command's stderr is shown (its last three lines) with every
secret this run has read, and the command's own output, replaced by
`[redacted]`.

`vaultline doctor` has a `credentials` check. It looks at each source
without reading a value: whether the variable is set, whether the
credential or file exists, and on unix whether the file's mode is safe.
It does not run commands.

## systemd

`vaultline timer generate` writes one `LoadCredential=<id>` line per
`*_credential` source into each service. Without a path, systemd 250 and
newer look the credential up in `/etc/credstore/<id>`, so put it there
(root, `chmod 600`). On systemd 247 to 249, edit the line to give the
path: `LoadCredential=<id>:/etc/vaultline/<id>`. With systemd 250 or
newer, `LoadCredentialEncrypted=` keeps the file encrypted at rest;
`vaultline doctor` reports the systemd version.

Environment sources keep working through the root-only
`EnvironmentFile=` that the units name. `timer generate` does not
switch them to credentials for you.

## Least privilege

- Run Vaultline as a dedicated system user (`vaultline`) that can read
  the sources it backs up and nothing else it does not need.
- Give each backend a credential limited to the repository:
  - an S3 key whose policy allows only the bucket (or prefix) of the
    repository;
  - an SFTP account that can reach only the repository directory;
  - an FTP account limited to its directory.
- For hosts you trust less, use an append-only repository (restic's
  `rest-server --append-only`): a compromised host can then add
  snapshots but not delete them. Run `prune` from a trusted host.
- Keep the state directory (`VAULTLINE_STATE_DIR`) owner-only. On unix
  Vaultline creates it and its `history` directory 0700 and writes
  `state.json` 0600. A directory that already exists keeps its mode;
  `vaultline doctor` warns when it is open to group or others.

## The 0.8.0–2.0.0 password disclosure

Every release from 0.8.0 to 2.0.0 could print the repository password
when restic rejected it: the error message put the password's value
where it meant to name the variable. With restic 0.17 or newer this
also happened with the **correct** password when the repository was
locked. The text went to stderr and the JSON log, so to the journal,
cron mail or a log shipper.

It was fixed in 2.0.1, published as advisory
[GHSA-qhhv-hjvj-4pwq](https://github.com/bloopdex/vaultline/security/advisories/GHSA-qhhv-hjvj-4pwq).
If you ran an affected version, read
[security-advisory-2.0.1.md](security-advisory-2.0.1.md): search your
logs for the message and rotate the password (`restic key add`, then
`restic key remove` of the old key) if it appears.

Since then, tests check that no form of a hostile password (one with
`"`, `\`, `@`, `%`, `:` and a space, raw, JSON-escaped or
percent-encoded) appears in any output or in any file of the state
directory. They cover failures (wrong password, locked repository,
corruption) and each credential source, on success and on failure
(`tests/credentials.rs`, `tests/health.rs`, `tests/operations.rs`).

## Not in 3.0

- `vaultline key rotate` (optional in the design) is not implemented.
  Rotate with `restic key add` and `restic key remove`.
- Windows: a secret file's ACL is not checked.
