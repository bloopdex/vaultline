#!/bin/sh
# Build Dashboard 2.0 (ADR-015) into one directory: the static musl
# `vaultline-dashboard` binary, the built web app and the files the
# image and the tarball need. The Containerfile copies from this
# directory, so the image holds exactly what the tarball holds.
#
#   sh scripts/build-dashboard.sh <out dir>
#
# Needs Node (npm ci), Rust with the x86_64-unknown-linux-musl target and
# musl-tools (rusqlite builds SQLite from source).
set -eu

out=$1
root=$(cd "$(dirname "$0")/.." && pwd)
target=x86_64-unknown-linux-musl

(cd "$root/dashboard/web" && npm ci --no-audit --no-fund && npm run build)
cargo build --release --locked --target "$target" -p vaultline-dashboard \
    --manifest-path "$root/Cargo.toml"

rm -rf "$out"
mkdir -p "$out"
cp "$root/target/$target/release/vaultline-dashboard" "$out/"
cp -R "$root/dashboard/web/dist" "$out/web"
cp "$root/LICENSE" "$out/"
cp "$root/dashboard/README.md" "$out/"
"$out/vaultline-dashboard" --version
