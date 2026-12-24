#!/usr/bin/env bash
# Vaultline 3.0 restic compatibility probes (design questions in
# docs/3.0/VAULTLINE-3.0-RESEARCH.md, "Open questions" 4).
#
#   restic-3.0-probes.sh <restic-binary> <output-dir>
#
# Every case writes <case>.cmd (the argv, no secret: the password is the
# throwaway RESTIC_PASSWORD below, never on argv), <case>.stdout,
# <case>.stderr and <case>.exit. Nothing here talks to a network service:
# all repositories are local directories under a scratch dir.
set -u
R="$1"
OUT="$2"
mkdir -p "$OUT"
W="$(mktemp -d)"
export RESTIC_PASSWORD="probe-password-not-a-secret"
export RESTIC_CACHE_DIR="$W/cache"

run() { # run <case> <args...>: record argv, output and exit code
  local name="$1"; shift
  printf '%s\n' "restic $*" > "$OUT/$name.cmd"
  timeout 300 "$R" "$@" > "$OUT/$name.stdout" 2> "$OUT/$name.stderr" < /dev/null
  echo $? > "$OUT/$name.exit"
}

# After a signal: wait up to 60 s for the process to exit on its own. A
# process still alive then is recorded as hung (<case>.hung) and killed
# with SIGKILL, so one probe can never stall the others.
await_exit() { # await_exit <case> <pid> <signal>
  local name="$1" pid="$2" sig="$3" i
  for i in $(seq 1 60); do
    kill -0 "$pid" 2>/dev/null || break
    sleep 1
  done
  if kill -0 "$pid" 2>/dev/null; then
    echo "still running 60s after SIG$sig; killed with SIGKILL" > "$OUT/$name.hung"
    kill -KILL "$pid"
  fi
  wait "$pid"
  echo $? > "$OUT/$name.exit"
}

"$R" version > "$OUT/version.txt" 2>&1

# ---- 1. SIGTERM / SIGINT during a backup ---------------------------------
sig_probe() { # sig_probe <case> <signal> <delay>
  local name="$1" sig="$2" delay="$3"
  local repo="$W/sig-$name"
  "$R" -r "$repo" init -q
  printf '%s\n' "restic -r <repo> backup <1.5 GiB random> --json; kill -$sig after ${delay}s" > "$OUT/$name.cmd"
  "$R" -r "$repo" backup "$W/big" --json > "$OUT/$name.stdout" 2> "$OUT/$name.stderr" &
  local pid=$!
  sleep "$delay"
  kill "-$sig" "$pid"
  local start=$SECONDS
  await_exit "$name" "$pid" "$sig"
  echo "$((SECONDS - start))" > "$OUT/$name.seconds_to_exit"
  "$R" -r "$repo" snapshots --json > "$OUT/$name.after-snapshots.json" 2>&1
  "$R" -r "$repo" --no-lock list locks > "$OUT/$name.after-locks.txt" 2>&1
  "$R" -r "$repo" check > "$OUT/$name.after-check.txt" 2>&1
  echo $? > "$OUT/$name.after-check.exit"
}
mkdir -p "$W/big"
head -c 1536M /dev/urandom > "$W/big/random.bin"
sig_probe sigterm-backup TERM 4
sig_probe sigint-backup INT 4
# A signal while restic is idle (stdin backup waiting for input).
idle_probe() {
  local name="$1" sig="$2"
  local repo="$W/sig-$name"
  "$R" -r "$repo" init -q
  printf '%s\n' "restic -r <repo> backup --stdin --stdin-filename held; kill -$sig while it waits" > "$OUT/$name.cmd"
  mkfifo "$W/fifo-$name"
  "$R" -r "$repo" backup --stdin --stdin-filename held < "$W/fifo-$name" > "$OUT/$name.stdout" 2> "$OUT/$name.stderr" &
  local pid=$!
  exec 9> "$W/fifo-$name"   # keep the writer open: restic blocks on read
  sleep 3
  kill "-$sig" "$pid"
  local start=$SECONDS
  await_exit "$name" "$pid" "$sig"
  echo "$((SECONDS - start))" > "$OUT/$name.seconds_to_exit"
  exec 9>&-
  "$R" -r "$repo" --no-lock list locks > "$OUT/$name.after-locks.txt" 2>&1
  "$R" -r "$repo" snapshots --json > "$OUT/$name.after-snapshots.json" 2>&1
}
idle_probe sigterm-idle TERM
idle_probe sigint-idle INT
rm -rf "$W/big"

# ---- 2. forget <ids> --json -----------------------------------------------
export RESTIC_REPOSITORY="$W/forget"
"$R" init -q
mkdir -p "$W/fsrc"
for n in 1 2 3; do
  echo "content $n" > "$W/fsrc/file.txt"
  "$R" backup -q "$W/fsrc"
done
"$R" snapshots --json > "$OUT/forget-initial-snapshots.json"
# No jq on the runner image: the snapshot list's own "id" keys (64 hex).
mapfile -t IDS < <(grep -o '"id":"[0-9a-f]\{64\}"' "$OUT/forget-initial-snapshots.json" | cut -d'"' -f4)
if [ "${#IDS[@]}" -ne 3 ]; then
  echo "expected 3 snapshot ids, got ${#IDS[@]}" > "$OUT/forget-ABORTED.txt"
  exit 1
fi
printf '%s\n' "${IDS[@]}" > "$OUT/forget-initial-ids.txt"
run forget-one-id forget --json "${IDS[0]}"
run forget-same-id-again forget --json "${IDS[0]}"
run forget-unknown-short-id forget --json deadbeef
run forget-invalid-id forget --json 'not-an-id!'
run forget-mixed-known-unknown forget --json "${IDS[1]}" deadbeef
run forget-policy-dry-run forget --json --keep-last 1 --dry-run
"$R" snapshots --json > "$OUT/forget-final-snapshots.json"

# ---- 3. restore --dry-run --json ------------------------------------------
export RESTIC_REPOSITORY="$W/restore"
"$R" init -q
S="$W/rsrc"
mkdir -p "$S/sub" "$S/emptydir"
echo alpha > "$S/a.txt"
echo bravo > "$S/b.txt"
echo charlie > "$S/sub/c.txt"
ln -s a.txt "$S/link-to-a"
"$R" backup -q "$S"
run restore-dry-empty-target restore latest --target "$W/t1" --dry-run --json
run restore-dry-empty-target-verbose restore latest --target "$W/t1" --dry-run --json -vv
ls -A "$W/t1" > "$OUT/restore-dry-empty-target.target-after.txt" 2>&1
# A populated target: one file changed, one removed, one extra.
"$R" restore -q latest --target "$W/t2"
T2="$W/t2$S"
echo "alpha changed locally" > "$T2/a.txt"
rm "$T2/b.txt"
echo extra > "$T2/extra.txt"
for mode in always if-changed if-newer never; do
  run "restore-dry-populated-$mode" restore latest --target "$W/t2" --dry-run --json -vv --overwrite "$mode"
done
run restore-dry-populated-delete restore latest --target "$W/t2" --dry-run --json -vv --delete
run restore-dry-include restore latest --target "$W/t3" --dry-run --json -vv --include "$S/sub"
run restore-dry-missing-snapshot restore deadbeef --target "$W/t4" --dry-run --json
# Real run, to compare the plan with what happens.
run restore-real-populated-if-changed restore latest --target "$W/t2" --json -vv --overwrite if-changed
cat "$T2/a.txt" > "$OUT/restore-real-populated-if-changed.a-after.txt" 2>&1
ls -A "$T2" > "$OUT/restore-real-populated-if-changed.target-after.txt" 2>&1

rm -rf "$W"
echo "probes written to $OUT"
