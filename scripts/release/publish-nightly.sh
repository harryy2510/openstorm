#!/usr/bin/env bash
set -euo pipefail

archive=${1:?Pass the path to the Mac ZIP}
repo=${GITHUB_REPOSITORY:?GitHub repository required}
commit=${GITHUB_SHA:?GitHub commit required}
attempt=${GITHUB_RUN_ID:?GitHub run ID required}-${GITHUB_RUN_ATTEMPT:?GitHub run attempt required}
stable=OpenStorm-macos-arm64.zip
staged="OpenStorm-macos-arm64-$attempt.zip"
backup="OpenStorm-macos-arm64-previous-$attempt.zip"
release_endpoint="repos/$repo/releases"
scratch=$(mktemp -d)
old_id=

asset() {
  gh api "$release_endpoint/$release/assets" --paginate \
    --jq ".[] | select(.name == \"$1\" and .state == \"uploaded\") | [.id, .digest] | @tsv"
}

rename_asset() {
  gh api "$release_endpoint/assets/$1" --method PATCH -f "name=$2" --silent
}

cleanup() {
  local status=$? current
  if [[ "$status" != 0 && -n "$old_id" ]] && current=$(asset "$stable") && [[ -z "$current" ]]; then
    rename_asset "$old_id" "$stable" || true
  fi
  rm -rf "$scratch"
}
trap cleanup EXIT

main=$(gh api "repos/$repo/git/ref/heads/main" --jq '.object.sha')
if [[ "$main" != "$commit" ]]; then
  echo 'A newer commit is on main. Its workflow will publish the Nightly.'
  exit 0
fi

cat > "$scratch/notes.md" <<NOTES
Built from $commit. Download OpenStorm-macos-arm64.zip for Apple silicon and unzip it.

This test build has an ad hoc signature and awaits notarization. If macOS says it cannot verify the developer, follow [Apple's Open Anyway steps](https://support.apple.com/en-us/102445) for this app.
NOTES

if ! release=$(gh api "$release_endpoint/tags/nightly" --jq '.id'); then
  cp "$archive" "$scratch/$stable"
  gh release create nightly "$scratch/$stable" --repo "$repo" --prerelease \
    --title Nightly --notes-file "$scratch/notes.md" --target "$commit"
  exit
fi

cp "$archive" "$scratch/$staged"
gh release upload nightly "$scratch/$staged" --repo "$repo"
staged_asset=$(asset "$staged")
IFS=$'\t' read -r staged_id digest <<< "$staged_asset"
expected=$(shasum -a 256 "$archive")
if [[ -z "$staged_id" || "$digest" != "sha256:${expected%% *}" ]]; then
  echo 'GitHub did not confirm the digest of the staged Nightly ZIP' >&2
  exit 1
fi

old_asset=$(asset "$stable")
IFS=$'\t' read -r old_id _ <<< "$old_asset"
if [[ -n "$old_id" ]]; then
  rename_asset "$old_id" "$backup"
fi
rename_asset "$staged_id" "$stable"

gh api "repos/$repo/git/refs/tags/nightly" --method PATCH -f "sha=$commit" -F force=true --silent
gh release edit nightly --repo "$repo" --prerelease --notes-file "$scratch/notes.md"
if [[ -n "$old_id" ]]; then
  gh api "$release_endpoint/assets/$old_id" --method DELETE --silent
fi
