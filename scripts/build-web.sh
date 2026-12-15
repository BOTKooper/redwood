#!/bin/bash
# Compile the same UI for WebGPU, then embed it in the native executable.
set -euo pipefail
cd "$(dirname "$0")/.."
target=${CARGO_TARGET_DIR:-target}
version=$(awk '/^name = "wasm-bindgen"$/ {getline; gsub(/"/,"",$3); print $3; exit}' Cargo.lock)
if [[ "$(wasm-bindgen --version 2>/dev/null || true)" != "wasm-bindgen $version" ]]; then
    export PATH="$target/web-tools/bin:$PATH"
    if [[ "$(wasm-bindgen --version 2>/dev/null || true)" != "wasm-bindgen $version" ]]; then
        cargo install --locked --root "$target/web-tools" --version "=$version" wasm-bindgen-cli
    fi
fi
cargo build --locked --release --no-default-features --target wasm32-unknown-unknown
wasm="$target/wasm32-unknown-unknown/release/redwood.wasm"
web=$(mktemp -d "$target/web.XXXXXXXX")
trap 'rm -rf "$web"' EXIT
wasm-bindgen --target web --no-typescript --out-dir "$web" --out-name app "$wasm"
rune=$(cargo metadata --format-version 1 --locked --filter-platform wasm32-unknown-unknown --no-default-features | python3 -c 'import json,sys,os; print(os.path.dirname(next(p["manifest_path"] for p in json.load(sys.stdin)["packages"] if p["name"]=="rune")))')
cp "$rune"/assets/web/Inter-*.ttf "$web/"
# Keep ordinary desktop builds and their packaging inputs independent.
target="$target/dual"
REDWOOD_WEB_DIR="$web" cargo build --target-dir "$target" --release --locked
echo "Desktop: $target/release/redwood"
echo "Server:  $target/release/redwood --serve"
