# Security advisory: repository password printed in an error message

**Status:** fixed in 2.0.1, released 2026-12-24. Fixing commit on
master: `bb5c375`. Published as GitHub advisory
[GHSA-qhhv-hjvj-4pwq](https://github.com/bloopdex/vaultline/security/advisories/GHSA-qhhv-hjvj-4pwq).
**Affected:** every published release (v0.8.0, v0.9.0, v1.0.0, v2.0.0).
**Severity:** high for hosts whose logs are collected or readable by
others; otherwise the exposure stays on the host that already holds the
password.

## What happens

When restic rejected the repository password, Vaultline's error message
put the password *value* where it meant to name the environment
variable:

```
error: the repository password was rejected — check the <password> environment variable
```

The line goes to stderr and, in the default JSON log format, into the
JSON log line on stderr. Under a systemd timer that is the journal;
under cron it is wherever cron's output goes; with a log shipper it is
the shipper's index.

Two situations produce it:

1. **A wrong password.** The value printed is the one in the variable:
   wrong, but often a typo of the real password or an old one.
2. **A locked repository, with restic 0.17 or newer.** restic ≥ 0.17
   exits 11 when another process holds the repository lock, and
   Vaultline read exit 11 as "password rejected". The value printed is
   the **correct** password. This happens on ordinary lock contention,
   for example a prune while a backup runs, or after a crashed run left
   a stale lock. With restic older than 0.17 a lock produces a different
   message, without the password.

Probed on v2.0.0 with restic 0.20.0 (lock contention printed the
correct password on stderr and in the JSON log line). v0.8.0, v0.9.0
and v1.0.0 contain the same code and were confirmed by reading it, not
by running them.

Not affected: the state file, the repository itself, process argv, the
generated systemd units. The password was never sent anywhere by
Vaultline; it was written to the output that the operator's own logging
keeps.

## Am I affected?

Only if the message above was ever printed. Search every place that
kept Vaultline's stderr:

```sh
journalctl -u 'vaultline-*' --no-pager | grep -F 'repository password was rejected — check the'
grep -rF 'repository password was rejected — check the' /var/log /path/to/your/logs
```

Also search log shippers and CI logs. The fixed message reads
"…check the environment variable named by application.storage.password_env"
and contains no value: matches of that form are not exposures.

No match anywhere: nothing was exposed. A match: the text between
"check the" and "environment variable" is a password, the correct one
if the run hit a lock.

## What to do

1. **Upgrade to 2.0.1** (installers in the README, or build from source
   at tag `v2.0.1`). Read the CHANGELOG's "Behavior changes" first.
2. **If a match shows the correct password, rotate it.** restic
   repository passwords protect the repository's key files:

   ```sh
   restic -r <repo> key add          # new password
   restic -r <repo> key list         # note the old key's ID
   restic -r <repo> key remove <old-id>
   ```

   Then update the variable named by `application.storage.password_env`
   (for timers: `/etc/vaultline/<app>.env`). Changing the key password
   does not change the repository's master key. Someone who has both
   the old password and a copy of the old key file (an old copy of the
   repository) can still decrypt it. If that is in your threat model,
   create a new repository with a new password and back up into it.
3. **Remove the exposed lines** from logs you control: rotate or vacuum
   the journal (`journalctl --rotate && journalctl --vacuum-time=…`),
   delete the affected log files or entries, and purge them from
   log-shipper indexes per that system's procedure.
4. **A wrong value that matched** is worth rotating too if it is close
   to the real password or is a password used elsewhere.

## Related hardening in 2.0.1 (lower severity)

These were found in the same audit. None was observed leaking in
practice.

- **Database connection strings.** A URI password containing `/`, a
  `password=` in the URI query string, or `sslpassword` could reach the
  `pg_dump`/`pg_restore` command line (visible to local users through
  the process list) and error messages. Fixed: such passwords go to the
  temporary passfile, `sslpassword` is refused, and parse errors no
  longer quote the connection string.
- **A literal secret in a `*_env` field.** Writing the password itself
  where the variable *name* belongs made the "variable … is not set"
  error repeat it. Fixed: validation rejects anything that is not a
  variable name, without quoting it.
- **Inherited `RESTIC_PASSWORD_FILE` / `RESTIC_PASSWORD_COMMAND`.**
  restic prefers either over `RESTIC_PASSWORD`, so a stray one in the
  environment silently replaced the declared password. Vaultline now
  removes both from restic's environment.
