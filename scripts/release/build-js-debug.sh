#!/usr/bin/env bash
set -euo pipefail

destination=${1:?Pass the destination for the js-debug bundle}
release=$(cd "$(dirname "$0")" && pwd)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
archive=${2:-"$scratch/js-debug.tgz"}
revision=2509223932b4728cba8e46a0934ef6b48302b45c

if [[ $# -lt 2 ]]; then
  curl --fail --silent --show-error --location --retry 3 \
    "https://codeload.github.com/microsoft/vscode-js-debug/tar.gz/$revision" \
    --output "$archive"
fi
printf '%s  %s\n' \
  'f6ec78b0e25e385755e63ef0d240d2df9840542d1b2404f20a451628efeb20c1' \
  "$archive" | shasum -a 256 -c
tar -xzf "$archive" -C "$scratch" --strip-components=1
(
  cd "$scratch"
  npm ci --ignore-scripts --include=optional --no-audit --no-fund
  unset ESBUILD_BINARY_PATH
  node "$release/js-debug-esbuild.mjs"
  node_modules/.bin/gulp flatSessionBundle
)
test -s "$scratch/dist/LICENSE"
test -s "$scratch/dist/src/flatSessionLauncher.js"
mkdir -p "$destination"
cp -R "$scratch/dist/." "$destination/"
