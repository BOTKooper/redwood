#!/bin/bash
# Package an existing macOS build. Usage: scripts/bundle.sh [debug|release]
set -euo pipefail

cd "$(dirname "$0")/.."
profile=${1:-debug}
case "$profile" in
    debug|release) ;;
    *) echo "Usage: $0 [debug|release]" >&2; exit 2 ;;
esac
target=${CARGO_TARGET_DIR:-target}
binary="$target/$profile/redwood"
if [[ ! -x "$binary" ]]; then
    echo "Missing $binary. Build the $profile binary first." >&2
    exit 1
fi

stage=$(mktemp -d "$target/.redwood.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
contents="$stage/Redwood.app/Contents"
mkdir -p "$stage/Redwood.iconset" "$contents/MacOS" "$contents/Resources"
swift assets/Redwood.swift "$stage/Redwood.iconset"
iconutil -c icns "$stage/Redwood.iconset" -o "$contents/Resources/Redwood.icns"
cp "$binary" "$contents/MacOS/Redwood"

version=$(awk -F '"' '/^version *=/ {print $2; exit}' Cargo.toml)
cat > "$contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>Redwood</string>
    <key>CFBundleIconFile</key><string>Redwood.icns</string>
    <key>CFBundleIdentifier</key><string>local.redwood.redis</string>
    <key>CFBundleName</key><string>Redwood</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSLocalNetworkUsageDescription</key><string>Connect to Redis servers on your local network.</string>
</dict>
</plist>
PLIST
plutil -lint "$contents/Info.plist"
codesign --force --sign - "$stage/Redwood.app"
codesign --verify --strict "$stage/Redwood.app"

if [[ -e "$target/Redwood.app" ]]; then
    mv "$target/Redwood.app" "$stage/previous.app"
fi
mv "$stage/Redwood.app" "$target/Redwood.app"
echo "Built $target/Redwood.app"
