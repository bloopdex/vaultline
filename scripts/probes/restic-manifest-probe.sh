#!/usr/bin/env bash
# Vaultline 3.0 D-1 probe: can a manifest file inside a snapshot be found
# and read back, and can its snapshot path travel in a tag?
#
#   restic-manifest-probe.sh <restic-binary> <output-dir>
#
# Each case writes <case>.cmd/.stdout/.stderr/.exit. The repository is a
# local directory; the password is a throwaway value in the environment.
set -u
R="$1"; OUT="$2"; mkdir -p "$OUT"
W="$(mktemp -d)"
export RESTIC_PASSWORD="probe-password-not-a-secret"
export RESTIC_CACHE_DIR="$W/cache"
export RESTIC_REPOSITORY="$W/repo"
# Windows (Git Bash): restic.exe wants native paths.
native() { if command -v cygpath >/dev/null; then cygpath -w "$1"; else printf '%s' "$1"; fi; }

run() {
  local name="$1"; shift
  printf '%s\n' "restic $*" > "$OUT/$name.cmd"
  timeout 300 "$R" "$@" > "$OUT/$name.stdout" 2> "$OUT/$name.stderr" < /dev/null
  echo $? > "$OUT/$name.exit"
}

"$R" version > "$OUT/version.txt" 2>&1
"$R" init -q

# Data: many files, so a full listing has a measurable cost.
mkdir -p "$W/data"
for i in $(seq 1 2000); do echo "file $i" > "$W/data/f$i.txt"; done
# The manifest, staged under its own temp dir as D-1 proposes.
STAGE="$(mktemp -d "$W/stage.XXXXXX")"
mkdir -p "$STAGE/.vaultline"
printf '{"schema":"vaultline.manifest/1","app":"probeapp","note":"comma, and = signs"}\n' > "$STAGE/.vaultline/manifest.json"

# The snapshot-internal path: ask restic itself after the backup rather
# than guessing the Windows mapping.
run backup backup --json --tag vaultline --tag vl-app=probeapp "$(native "$W/data")" "$(native "$STAGE")"
SNAP=$(grep -o '"snapshot_id":"[0-9a-f]*"' "$OUT/backup.stdout" | tail -1 | cut -d'"' -f4)
echo "$SNAP" > "$OUT/snapshot-id.txt"

# 1. Full listing: is the manifest there, under which path, and at what cost?
start=$(date +%s%N)
run ls-full ls --json "$SNAP"
echo $(( ($(date +%s%N) - start) / 1000000 )) > "$OUT/ls-full.ms"
grep -o '"path":"[^"]*manifest.json"' "$OUT/ls-full.stdout" | head -1 | cut -d'"' -f4 > "$OUT/manifest-snapshot-path.txt"
MP="$(cat "$OUT/manifest-snapshot-path.txt")"
MDIR="${MP%/.vaultline/manifest.json}"

# 2. Filtered listing: only the staging dir.
start=$(date +%s%N)
run ls-filtered ls --json "$SNAP" "$MDIR"
echo $(( ($(date +%s%N) - start) / 1000000 )) > "$OUT/ls-filtered.ms"

# 3. dump by the snapshot path: are the bytes identical?
run dump dump "$SNAP" "$MP"
if cmp -s "$OUT/dump.stdout" "$STAGE/.vaultline/manifest.json"; then echo identical; else echo DIFFERENT; fi > "$OUT/dump.compare"

# 4. A tag carrying the snapshot path (no comma in it). Tags are part of
#    the snapshot object; `restic tag` would rewrite the id, so the tag
#    must be given at backup time: a second backup with the path known
#    in advance (same staging dir, so the same snapshot path).
run backup-tagged backup --json --tag vaultline --tag "vl-manifest=$MP" "$(native "$W/data")" "$(native "$STAGE")"
SNAP2=$(grep -o '"snapshot_id":"[0-9a-f]*"' "$OUT/backup-tagged.stdout" | tail -1 | cut -d'"' -f4)
run snapshots-tagged snapshots --json --tag vaultline
run dump-by-tag dump "$SNAP2" "$MP"

# 5. Tag edge cases: a comma splits a --tag value into two tags.
run backup-comma-tag backup --json --tag "vl-x=a,b" "$(native "$STAGE")"
run snapshots-latest snapshots --json latest

# 6. Missing file and missing snapshot.
run dump-missing-file dump "$SNAP" "$MDIR/.vaultline/nope.json"
run dump-missing-snapshot dump deadbeef "$MP"

rm -rf "$W"
echo "probes written to $OUT"
