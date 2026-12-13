---
name: release
description: How OpenStorm builds and publishes the nightly macOS release and packages OpenStorm.app. Read before touching .github/workflows/nightly.yml, crates/storm-app/macos or app packaging.
---

# Releasing OpenStorm

## What runs today

- Every push to main runs `.github/workflows/nightly.yml` on macos-latest (Apple silicon). It builds `cargo build --release --bin openstorm`, packages `OpenStorm.app`, zips it, deletes the old `nightly` prerelease and tag, and publishes a new one pointing at that commit.
- Bundle layout: `OpenStorm.app/Contents/MacOS/openstorm` and `OpenStorm.app/Contents/Info.plist`, made from `crates/storm-app/macos/Info.plist` with `@VERSION@` replaced by the workspace version from `Cargo.toml`, then checked with `plutil -lint`. From T3 on, the editor font is embedded in the binary (`include_bytes!` in `storm-editor`), so `Resources/` is not needed yet.
- Bundle id: `io.github.harryy2510.openstorm`, as in the Info.plist. It is a reverse-DNS name on a domain the owner controls; change it only with a DECISIONS.md entry.
- Zip: `ditto -c -k --keepParent OpenStorm.app OpenStorm-macos-arm64.zip`.
- The last published nightly can be checked with `gh api repos/{owner}/{repo}/releases/tags/nightly --jq '{published_at, target_commitish, assets: [.assets[].name]}'`.

## Rules

- Builds are unsigned until the owner adds his Apple developer certificate. The release notes must tell users to run `xattr -dr com.apple.quarantine /Applications/OpenStorm.app` (the current notes lack it; task T11 adds it).
- The app must ignore launch arguments that start with `-`: macOS can pass `-psn_...` the first time a quarantined app opens.
- A nightly built from a red main is still published today; after each merge the orchestrator checks both workflows and fixes main first if either fails.
- Packaging runs only in Nightly, after merge. The macOS CI job builds the release binary but does not package it, so a packaging mistake shows up as a failed Nightly run on main, which the orchestrator treats as a broken main. `plutil -lint` runs before publishing; T11 adds the bundle id and version checks.
