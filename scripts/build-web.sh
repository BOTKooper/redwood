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
cargo build --locked --profile web --no-default-features --target wasm32-unknown-unknown
wasm="$target/wasm32-unknown-unknown/web/redwood.wasm"
web=$(mktemp -d "$target/web.XXXXXXXX")
trap 'rm -rf "$web"' EXIT
wasm-bindgen --target web --no-typescript --remove-name-section --remove-producers-section \
    --out-dir "$web" --out-name app "$wasm"
rune=$(cargo metadata --format-version 1 --locked --filter-platform wasm32-unknown-unknown --no-default-features | python3 -c 'import json,sys,os; print(os.path.dirname(next(p["manifest_path"] for p in json.load(sys.stdin)["packages"] if p["name"]=="rune")))')
cp "$rune"/assets/web/Inter-*.ttf "$rune"/assets/IBMPlexMono-Regular.ttf \
    "$rune"/assets/{Inter,IBMPlexMono}-LICENSE.txt "$web/"
cp web/*.js web/favicon.svg web/favicon.ico "$web/"
# Keep relative imports, generated snippets and fonts under the same immutable URL prefix.
python3 - "$web" <<'PY'
import gzip, hashlib, pathlib, sys

root = pathlib.Path(sys.argv[1])
bundle = hashlib.sha256()
for path in sorted(root.rglob("*")):
    if path.is_file():
        data = path.read_bytes()
        bundle.update(path.relative_to(root).as_posix().encode() + b"\0")
        bundle.update(hashlib.sha256(data).digest())
        if len(data) >= 1024:
            path.with_name(path.name + ".gz").write_bytes(gzip.compress(data, compresslevel=6, mtime=0))
prefix = "/assets/" + bundle.hexdigest()[:24] + "/"
(root / "prefix").write_text(prefix)
html = pathlib.Path("web/index.html").read_text()
(root / "index.html").write_text(html.replace("/assets/", prefix))
PY
# Keep ordinary desktop builds and their packaging inputs independent.
target="$target/dual"
REDWOOD_WEB_DIR="$web" cargo build --target-dir "$target" --release --locked
echo "Desktop: $target/release/redwood"
echo "Server:  $target/release/redwood --serve"
