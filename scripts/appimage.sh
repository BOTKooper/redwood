#!/bin/bash
# Build a type-2 AppImage from the same stripped binary and desktop files as the tarball.
set -euo pipefail

cd "$(dirname "$0")/.."
[[ $(uname -m) == x86_64 ]] || { echo "AppImage requires x86_64" >&2; exit 1; }
target=$(cd "${CARGO_TARGET_DIR:-target}" && pwd -P)
version=$(awk -F '"' '/^version *=/ {print $2; exit}' Cargo.toml)
name="Redwood-$version-linux-x86_64"
stage=$(mktemp -d "$target/.appimage.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT

curl -fsSL --retry 3 https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64 -o "$stage/runtime"
echo "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d  $stage/runtime" | sha256sum --check
id=local.redwood.redis
app="$stage/AppDir"
mkdir -p "$app/usr"
tar -xzf "$target/$name.tar.gz" -C "$app/usr"
ln -s usr/bin/redwood "$app/AppRun"
ln -s "usr/share/applications/$id.desktop" "$app/$id.desktop"
ln -s "usr/share/icons/hicolor/256x256/apps/$id.png" "$app/$id.png"
ln -s "$id.png" "$app/.DirIcon"
mksquashfs "$app" "$stage/image" -noappend -all-root -no-progress
cat "$stage/runtime" "$stage/image" > "$stage/$name.AppImage"
chmod 755 "$stage/$name.AppImage"
mv "$stage/$name.AppImage" "$target/"
cd "$target"
sha256sum "$name.AppImage" > "$name.AppImage.sha256"
cat "$name.AppImage.sha256"
