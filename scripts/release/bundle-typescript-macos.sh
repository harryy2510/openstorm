#!/usr/bin/env bash
set -euo pipefail

app=${1:?Pass the path to OpenStorm.app}
version=7.0.2
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
archive=${2:-"$scratch/typescript.tgz"}
resources="$app/Contents/Resources/typescript"

if [[ $# -lt 2 ]]; then
  curl --fail --silent --show-error --location --retry 3 \
    "https://registry.npmjs.org/@typescript/typescript-darwin-arm64/-/typescript-darwin-arm64-$version.tgz" \
    --output "$archive"
fi
printf '%s  %s\n' \
  '828c336abf4cc12fda456a7a7f76b8294ab34630198ceb2618d08ce8b713817ba6f9d05f82c05530df8082f38209b82e5f289c93a2c986906ccf131e6c9f2cc8' \
  "$archive" | shasum -a 512 -c
mkdir -p "$resources"
tar -xzf "$archive" -C "$resources" --strip-components=1
test -s "$resources/LICENSE"
test -s "$resources/lib/lib.d.ts"
test "$("$resources/lib/tsc" --version)" = "Version $version"
