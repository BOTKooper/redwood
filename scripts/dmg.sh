#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
target=${CARGO_TARGET_DIR:-target}
app="$target/Redwood.app"
version=$(/usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' "$app/Contents/Info.plist")
name="Redwood-$version-arm64.dmg"
stage=$(mktemp -d "$target/.dmg.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
ditto "$app" "$stage/Redwood.app"
ln -s /Applications "$stage/Applications"
codesign --verify --strict "$stage/Redwood.app"
lipo -verify_arch arm64 "$stage/Redwood.app/Contents/MacOS/Redwood"
hdiutil create -quiet -ov -volname Redwood -srcfolder "$stage" -format UDZO "$target/$name"
hdiutil verify -quiet "$target/$name"
cd "$target"
shasum -a 256 "$name" > "$name.sha256"
cat "$name.sha256"
