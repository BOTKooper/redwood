#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
target=$(cd "${CARGO_TARGET_DIR:-target}" && pwd -P)
app="$target/Redwood.app"
version=$(/usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' "$app/Contents/Info.plist")
name="Redwood-$version-arm64.dmg"
stage=$(mktemp -d "$target/.dmg.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
ditto "$app" "$stage/Redwood.app"
ln -s /Applications "$stage/Applications"
codesign --verify --strict "$stage/Redwood.app"
lipo "$stage/Redwood.app/Contents/MacOS/Redwood" -verify_arch arm64
# DiskImages can briefly report "Resource busy" on hosted macOS runners.
for attempt in 1 2 3; do
    if hdiutil create -ov -volname Redwood -fs HFS+ -srcfolder "$stage" -format UDZO "$target/$name"; then
        break
    fi
    if [[ $attempt == 3 ]]; then exit 1; fi
    sleep $((attempt * 3))
done
hdiutil verify -quiet "$target/$name"
cd "$target"
shasum -a 256 "$name" > "$name.sha256"
cat "$name.sha256"
