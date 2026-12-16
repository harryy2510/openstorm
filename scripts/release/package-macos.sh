#!/usr/bin/env bash
set -euo pipefail

binary=${1:?Pass the path to the OpenStorm binary}
archive=${2:?Pass the output path for the Mac ZIP}
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
root=$(cd "$here/../.." && pwd)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
app="$scratch/OpenStorm.app"

version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml")
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([-+][A-Za-z0-9.+-]+)?$ ]]; then
  printf 'Invalid workspace version: %s\n' "$version" >&2
  exit 1
fi

mkdir -p "$app/Contents/MacOS" "$(dirname "$archive")"
cp "$binary" "$app/Contents/MacOS/openstorm"
python3 "$here/bundle-tsgolint.py" "$app" "${@:4:1}"
bash "$here/bundle-typescript-macos.sh" "$app" "${@:3:1}"
debugger=${OPENSTORM_JS_DEBUG_BUNDLE:?Pass the built js-debug bundle directory}
test -s "$debugger/LICENSE"
test -s "$debugger/src/flatSessionLauncher.js"
mkdir -p "$app/Contents/Resources/js-debug"
cp -R "$debugger/." "$app/Contents/Resources/js-debug/"
rm -f "$app/Contents/Resources/js-debug/src/"win32-app-container-tokens.*.node
sed "s/@VERSION@/$version/g" "$root/crates/storm-app/macos/Info.plist" > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
test "$(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist")" = io.github.harryy2510.openstorm

# The Mach-O linker's signature covers the executable only. Seal the finished app bundle.
codesign --force --sign - "$app/Contents/Resources/tsgolint/tsgolint"
codesign --force --sign - "$app"
ditto -c -k --sequesterRsrc --keepParent "$app" "$scratch/OpenStorm-macos-arm64.zip"
ditto -x -k "$scratch/OpenStorm-macos-arm64.zip" "$scratch/unpacked"
codesign --verify --strict "$scratch/unpacked/OpenStorm.app/Contents/Resources/tsgolint/tsgolint"
codesign --verify --deep --strict --verbose=2 "$scratch/unpacked/OpenStorm.app"
mv "$scratch/OpenStorm-macos-arm64.zip" "$archive"
