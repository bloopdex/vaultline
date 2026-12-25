#!/bin/sh
# Fresh-install smoke test of the Dashboard 2.0 image (ADR-015,
# docs/dashboard.md): a real `vaultline serve` on the host, the image run
# as documented (read-only root, no capabilities, the token mounted
# read-only), an administrator bootstrapped with `admin create`, then
# through the image: the headers, the Host rule, the sign-in rule, the
# CSRF rule, a backup started by a signed-in user, that serve's token
# never reaches a response or the log, that the image runs as a non-root
# user and holds no Vaultline CLI or restic. Removing the container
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
    "$engine" rm -fv "$name" >/dev/null 2>&1 || true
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

mkdir -p "$work/uploads" "$work/out"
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
# The container user (uid 10001) reads its own copy; production gives it
# owner 10001 and mode 0400 instead (docs/dashboard.md).
cp "$work/state/api-token" "$work/api-token"
chmod 0444 "$work/api-token"

host=127.0.0.1:8080
base=http://$host
"$engine" run -d --name "$name" --network host --read-only --tmpfs /tmp \
    --cap-drop ALL --security-opt no-new-privileges \
    -e VAULTLINE_DASHBOARD_LISTEN="$host" -e VAULTLINE_DASHBOARD_HOSTS="$host" \
    -v "$work/api-token:/run/secrets/vaultline-api-token:ro" "$image" >/dev/null
for _ in $(seq 50); do
    curl -fsS -o /dev/null "$base/healthz" 2>/dev/null && break
    sleep 0.2
done

curl -fsS -D "$work/out/index.head" -o "$work/out/index.html" "$base/" || fail "the page did not load"
grep -q '<div id="root">' "$work/out/index.html" || fail "not the dashboard page"
for header in "Content-Security-Policy: default-src 'self'" "X-Frame-Options: DENY" \
    "Referrer-Policy: no-referrer" "X-Content-Type-Options: nosniff"; do
    tr -d '\r' < "$work/out/index.head" | grep -qi "^$header" || fail "missing header: $header"
done

code=$(curl -s -o /dev/null -w '%{http_code}' -H 'Host: evil.example' "$base/")
[ "$code" = 421 ] || fail "a foreign Host got $code, not 421"
curl -fsS "$base/api/meta" > "$work/out/meta.json" || fail "meta"
grep -q '"setup_required":true' "$work/out/meta.json" || fail "a fresh install must ask for setup"
code=$(curl -s -o /dev/null -w '%{http_code}' "$base/api/apps")
[ "$code" = 401 ] || fail "signed out got $code, not 401"

# Bootstrap: the password goes through standard input, never an argument.
password=$(head -c 24 /dev/urandom | base64 | tr -d '/+=')
printf '%s\n' "$password" | "$engine" exec -i "$name" \
    vaultline-dashboard admin create --username smoke-admin >/dev/null || fail "admin create"
"$engine" exec "$name" vaultline-dashboard admin check >/dev/null || fail "admin check"

json='Content-Type: application/json'
printf '{"username":"smoke-admin","password":"%s"}' "$password" > "$work/login.json"
code=$(curl -s -D "$work/out/login.head" -o "$work/out/login.json" -w '%{http_code}' \
    -H "$json" -H "Origin: $base" --data-binary "@$work/login.json" "$base/api/auth/login")
rm -f "$work/login.json"
[ "$code" = 200 ] || fail "sign-in got $code"
cookie=$(tr -d '\r' < "$work/out/login.head" | sed -n 's/^[Ss]et-[Cc]ookie: \(__Host-vaultline_session=[^;]*\).*/\1/p')
[ -n "$cookie" ] || fail "no session cookie"
tr -d '\r' < "$work/out/login.head" | grep -i '^set-cookie:' | grep -q 'HttpOnly' || fail "cookie not HttpOnly"
csrf=$(sed -n 's/.*"csrf_token":"\([^"]*\)".*/\1/p' "$work/out/login.json")
[ -n "$csrf" ] || fail "no CSRF token"

curl -fsS -H "Cookie: $cookie" "$base/api/apps" > "$work/out/apps.json" || fail "apps"
grep -q '"smoke"' "$work/out/apps.json" || fail "apps does not list smoke"
code=$(curl -s -o /dev/null -w '%{http_code}' -H "Cookie: $cookie" -H "$json" \
    -d '{"kind":"backup"}' "$base/api/apps/smoke/operations")
[ "$code" = 403 ] || fail "a backup without the CSRF token got $code, not 403"

curl -fsS -H "Cookie: $cookie" -H "X-CSRF-Token: $csrf" -H "$json" -H "Origin: $base" \
    -d '{"kind":"backup"}' "$base/api/apps/smoke/operations" > "$work/out/start.json" \
    || fail "the backup did not start"
id=$(sed -n 's/.*"id":"\(op-[0-9]*\)".*/\1/p' "$work/out/start.json")
[ -n "$id" ] || fail "no operation id: $(cat "$work/out/start.json")"
state=
for _ in $(seq 300); do
    curl -fsS -H "Cookie: $cookie" "$base/api/operations/$id" > "$work/out/op.json"
    if grep -q '"state":"finished"' "$work/out/op.json"; then state=finished; break; fi
    sleep 0.5
done
[ "$state" = finished ] || fail "the backup did not finish: $(cat "$work/out/op.json")"
grep -q '"outcome":"success"' "$work/out/op.json" || fail "the backup failed: $(cat "$work/out/op.json")"
grep -q '"started_by":"smoke-admin"' "$work/out/op.json" || fail "the operation does not name its user"

# serve's token and the password never leave the server.
"$engine" logs "$name" > "$work/out/container.log" 2>&1
if grep -rqF "$token" "$work/out"; then fail "serve's token reached a response or the log"; fi
if grep -rqF "$password" "$work/out"; then fail "the password reached a response or the log"; fi

uid=$("$engine" exec "$name" id -u)
[ "$uid" != 0 ] || fail "the dashboard runs as root"
if "$engine" run --rm --entrypoint sh "$image" -c 'command -v restic || command -v vaultline || ls /etc/vaultline' >/dev/null 2>&1; then
    fail "the image holds restic, the vaultline CLI or a configuration"
fi

# Removing the dashboard changes nothing for the CLI.
"$engine" rm -fv "$name" >/dev/null
"$vaultline" history --config "$work/vaultline.yml" --json | grep -q '"kind":"backup"' \
    || fail "the CLI does not see the dashboard's backup"
echo "dashboard smoke ($engine): OK"
