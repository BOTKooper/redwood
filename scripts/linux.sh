#!/bin/bash
# Package the native release build for extraction into an installation prefix.
set -euo pipefail

cd "$(dirname "$0")/.."
target=$(cd "${CARGO_TARGET_DIR:-target}" && pwd -P)
version=$(awk -F '"' '/^version *=/ {print $2; exit}' Cargo.toml)
name="Redwood-$version-linux-$(uname -m).tar.gz"
stage=$(mktemp -d "$target/.linux.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT

id=local.redwood.redis
install -Dm755 "$target/release/redwood" "$stage/bin/redwood"
strip --strip-unneeded "$stage/bin/redwood"
install -Dm644 "assets/$id.desktop" "$stage/share/applications/$id.desktop"
install -Dm644 assets/redwood.png "$stage/share/icons/hicolor/256x256/apps/$id.png"
# Leave the permissions of existing prefix directories alone when extracting.
tar -czf "$target/$name" -C "$stage" bin/redwood \
    "share/applications/$id.desktop" "share/icons/hicolor/256x256/apps/$id.png"
cd "$target"
sha256sum "$name" > "$name.sha256"
cat "$name.sha256"
