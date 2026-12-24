# ADR-012 — Removing stale repository locks; finishing an interrupted reclamation

*Status: accepted · recorded 2026-12-17*

## Context

Two P1 items from the ADR-011 audit:

1. **A crashed run leaves restic's repository lock.** Vaultline reclaims
   its own state lock after a crash (ADR-007), but restic's lock inside
   the repository stays. Backups keep working, because they take a
   shared lock. Exclusive operations refuse: `check` (the inline L2
   gate) and `prune`. The documented recovery was a raw `restic unlock`
   with the storage wiring rebuilt by hand. For FTP that wiring is a
   generated rclone connection string.
2. **Repository space that is never reclaimed.** `backup prune --apply`
   ran `restic prune` only when it forgot a snapshot in the same run. If
   `forget` succeeded and `prune` then failed (killed, network, a lock),
   the next run found nothing new to forget and never pruned. The
   forgotten snapshots' data stayed in the repository indefinitely. A
   run killed between `forget` and its state record was worse. The
   engine no longer held the snapshots, the state never recorded them as
   forgotten, and every later run skipped them with a warning.

Probed against restic 0.20.0 on 2026-12-17 (Windows, local repository):

- `restic unlock` while a live process holds a lock: exit 0, nothing
  removed, nothing printed.
- After the holder is killed: `successfully removed 1 locks`, exit 0. A
  second run prints nothing and exits 0.
- A wrong password exits 12, a missing repository 10.
- `restic check` against a held lock exits **11** with
  `unable to create lock in backend: repository is already locked by PID
  … on HOST by USER`. Vaultline's classifier mapped 11 to "wrong
  password": a locked repository was diagnosed as a bad password (fixed
  here; the message now decides).
- On Windows, an open handle to the dead process keeps it visible to
  restic's same-host check. In production nothing holds that handle;
  the test closes it.

restic's documented rule (restic-unlock(1); restic forum, "Locking
issues / stale locks"): a lock is stale when it has not been refreshed
for 30 minutes (running operations refresh about every 5 minutes), or
when it was created on this host by a process that no longer exists.
`unlock --remove-all` removes live locks too.

## Decision — `vaultline backup unlock`

- It runs **restic's own `unlock`**, and never `--remove-all`. Vaultline
  never deletes lock files itself; restic decides what is stale.
- It first takes Vaultline's state lock. While another Vaultline
  operation is alive on this host, it refuses before contacting the
  repository.
- It reuses the storage wiring of every other command (repository URL,
  rclone/ssh options, credentials in environment variables). It never
  initializes a repository: a missing one is an error.
- After unlocking, it lists the locks that remain (`list locks` and
  `cat lock`, both `--no-lock`). If any remain, it reports each holder
  (shared/exclusive, PID, host, time) and **exits 1**. So
  `vaultline backup unlock && vaultline backup prune --apply` never
  prunes under a live lock.
- Running it again is safe: the second run removes nothing. An
  interrupted unlock is recovered the same way.
- It never runs automatically. Nothing changes unless the operator
  invokes it.

## Decision — reclamation is recorded and retried

- After a successful `forget`, the prune record is written **before**
  `restic prune` runs, with `reclaimed: false`. It is set to `true` once
  `restic prune` completes. The field is additive. Older records have no
  field and read as `true`, which is accurate: the old code wrote them
  only after a completed prune, or when nothing was forgotten. The
  state schema stays 1.
- `--apply` runs `restic prune` when this run forgot something **or** a
  recorded reclamation is pending. Otherwise it does not run, and says
  so: "nothing to reclaim (restic prune not run)".
- A snapshot that the plan forgets, that the engine no longer holds, and
  that the state never recorded as forgotten is recorded now and its
  space reclaimed. Before, it was skipped forever.
- A failed `restic prune` is reported precisely: which snapshots were
  forgotten and recorded, why the reclamation failed, and that the next
  `--apply` retries it. The dry run mentions a pending reclamation and
  changes nothing.
- The rehearsal-directory hygiene follows the forget, not the prune.

## Why not prune on every `--apply`

`restic prune` is not a cheap no-op. Even with nothing to delete, it
lists every pack and reads the index and every snapshot's trees. On a
remote repository, that is LIST requests across the whole `data/` tree,
plus downloads of whatever the local restic cache lacks: everything on
a new host. It holds an **exclusive** lock for its whole duration, and a
scheduled backup that starts meanwhile fails on the lock. Running it on
every apply would turn a routine "nothing to forget" run into a full
scan and a window where backups fail. Running it only on evidence keeps
retention correct and the cost proportional.

The trade-off: partial uploads of an interrupted *backup* (restic indexes
packs after uploading them, so an interruption can leave unindexed packs)
are reclaimed by the next prune that runs, not immediately. restic's
next backup reuses indexed data, so the waste is bounded by what was in
flight. The interrupted FTP upload is the probed case
(`ftp_interrupted_upload_never_becomes_a_backup`).

## Safety

- restic's `prune` never deletes data a remaining snapshot references.
  restic documents that its operations follow an add-first-delete-last
  policy and that backup and prune "can be interrupted at any point in
  time without damaging the repository"
  (https://restic.readthedocs.io/en/stable/077_troubleshooting.html).
  An interrupted prune leaves extra data at worst, which the retry
  reclaims. The integration test covers a prune that *fails*; a prune
  killed mid-repack is restic's guarantee, not a Vaultline test.
  Vaultline's state writes are atomic (write, then rename).
- Unlocking is unsafe only if an operation is running on another machine
  and has not refreshed its lock for 30 minutes (a suspended VM, a long
  partition). restic would then consider the lock stale. The docs say:
  never run unlock while any machine may be using the repository.
- Wrong-password diagnostics no longer interpolate the password. The
  previous code passed the password **value** into the message meant to
  name its environment variable, so a wrong password was printed to
  stderr and the log on every restic command. The message now points to
  `application.storage.password_env`, and the integration tests assert
  the value is absent.

## Alternatives considered

- **Automatic unlock before exclusive operations**: rejected. It would
  remove a lock without the operator's knowledge that a run had crashed,
  and the 30-minute rule makes it unsafe if another machine's lock
  refresh stalls.
- **Deleting `locks/` files directly**: rejected. It bypasses restic's
  staleness check and is backend-specific.
- **`prune` on every `--apply`**: rejected above (cost, exclusive lock).
- **A `--reclaim` flag to force a prune**: not added; no evidence of the
  need yet. `restic prune` can still be run by hand.

## Revisit conditions

- Evidence that interrupted-backup orphans grow large → record the
  interruption (for example, at the start of a backup, cleared on
  success) and treat it as pending reclamation.
- restic changes the `unlock` output (`successfully removed N locks`) or
  the lock-contention message: the unit tests pin both.
