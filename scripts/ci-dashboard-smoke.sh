#!/bin/sh
# Fresh-install smoke test of the dashboard image (ADR-014, docs/dashboard.md):
# a real `vaultline serve` on the host, the image run as documented
# (host network, read-only root, no capabilities), and checks through the
# image's nginx of the headers, the Host rule, the token rule, a backup
# started through the dashboard's proxy, and that the image holds no
# Vaultline, no restic and runs as a non-root user. Removing the container
# leaves the CLI and its history intact.
#
#   sh scripts/ci-dashboard-smoke.sh <docker|podman> <image> <vaultline binary>
set -eu

engine=$1
image=$2
vaultline=$(cd "$(dirname "$3")" && pwd)/$(basename "$3")
work=$(mktemp -d)
name="vaultline-dashboard-smoke-$engine"
serve_pid=

cleanup() {
    "$engine" rm -f "$name" >/dev/null 2>&1 || true
    if [ -n "$serve_pid" ]; then kill "$serve_pid" 2>/dev/null || true; fi
}
trap cleanup EXIT

fail() {
    echo "FAIL: $*" >&2
    echo "--- serve stderr" >&2
    tail -n 20 "$work/serve.err" >&2 || true
    echo "--- container log" >&2
    "$engine" logs "$name" >&2 || true
    exit 1
}

mkdir -p "$work/uploads"
echo photo > "$work/uploads/photo.txt"
cat > "$work/vaultline.yml" <<EOF
version: 2
application:
  name: smoke
  sources:
    files:
      - name: uploads
        paths: ["$work/uploads"]
  storage:
    kind: local
    path: "$work/repo"
    password_env: VAULTLINE_SMOKE_PASSWORD
  policies:
    - name: nightly
      schedule: "0 3 * * *"
      retention: { keep_last: 3 }
      verification: { level: 1 }
  restore:
    steps:
      - restore_files: { source: uploads, target: "$work/restored/uploads" }
EOF

export VAULTLINE_STATE_DIR="$work/state"
export VAULTLINE_SMOKE_PASSWORD="smoke-test-password"
"$vaultline" serve --config "$work/vaultline.yml" > "$work/serve.out" 2> "$work/serve.err" &
serve_pid=$!
for _ in $(seq 50); do
    grep -q "listening on http://127.0.0.1:8737" "$work/serve.out" && break
    sleep 0.2
done
grep -q "listening on" "$work/serve.out" || fail "serve did not start"
token=$(cat "$work/state/api-token")

"$engine" run -d --name "$name" --network host --read-only --tmpfs /tmp \
    --cap-drop ALL --security-opt no-new-privileges "$image" >/dev/null
for _ in $(seq 50); do
    curl -fsS -o /dev/null http://127.0.0.1:8080/ 2>/dev/null && break
    sleep 0.2
done

base=http://127.0.0.1:8080
curl -fsS -D "$work/index.head" -o "$work/index.html" "$base/" || fail "the page did not load"
grep -q "<title>Vaultline</title>" "$work/index.html" || fail "not the dashboard page"
for header in "Content-Security-Policy: default-src 'self'" "X-Frame-Options: DENY" \
    "Referrer-Policy: no-referrer" "X-Content-Type-Options: nosniff"; do
    tr -d '\r' < "$work/index.head" | grep -qi "^$header" || fail "missing header: $header"
done
curl -fsS "$base/app.js" -o /dev/null || fail "app.js did not load"

code=$(curl -s -o /dev/null -w '%{http_code}' -H 'Host: evil.example' "$base/")
[ "$code" = 421 ] || fail "a foreign Host got $code, not 421"
curl -fsS "$base/api/v1/version" | grep -q '"api":1' || fail "version through the proxy"
code=$(curl -s -o /dev/null -w '%{http_code}' "$base/api/v1/apps")
[ "$code" = 401 ] || fail "no token got $code, not 401"
auth="Authorization: Bearer $token"
curl -fsS -H "$auth" "$base/api/v1/apps" | grep -q '"name":"smoke"' || fail "apps with the token"

id=$(curl -fsS -H "$auth" -H 'Content-Type: application/json' -d '{"kind":"backup"}' \
    "$base/api/v1/apps/smoke/operations" | sed -n 's/.*"id":"\(op-[0-9]*\)".*/\1/p')
[ -n "$id" ] || fail "the backup did not start"
state=
for _ in $(seq 300); do
    doc=$(curl -fsS -H "$auth" "$base/api/v1/operations/$id")
    case "$doc" in *'"state":"finished"'*) state=finished; break ;; esac
    sleep 0.5
done
[ "$state" = finished ] || fail "the backup did not finish: $doc"
case "$doc" in *'"outcome":"success"'*) ;; *) fail "the backup failed: $doc" ;; esac

uid=$("$engine" exec "$name" id -u)
[ "$uid" != 0 ] || fail "nginx runs as root"
if "$engine" run --rm --entrypoint sh "$image" -c 'command -v restic || command -v vaultline || ls /etc/vaultline' >/dev/null 2>&1; then
    fail "the image holds restic, vaultline or a configuration"
fi

# Removing the dashboard changes nothing for the CLI.
"$engine" rm -f "$name" >/dev/null
"$vaultline" history --config "$work/vaultline.yml" --json | grep -q '"kind":"backup"' \
    || fail "the CLI does not see the dashboard's backup"
echo "dashboard smoke ($engine): OK"
