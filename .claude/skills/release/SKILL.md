---
name: release
description: How OpenStorm builds and publishes the nightly macOS release and packages OpenStorm.app. Read before touching .github/workflows/nightly.yml or app packaging.
---

# Releasing OpenStorm

- Every merge to main runs `.github/workflows/nightly.yml` on macos-latest and replaces the `nightly` prerelease on GitHub.
- Until the app opens a window, the release holds the bare `openstorm` binary as a tarball.
- Once it does, package `OpenStorm.app` instead:
    - `OpenStorm.app/Contents/Info.plist` with bundle id `dev.openstorm.OpenStorm`, version from Cargo.
    - `OpenStorm.app/Contents/MacOS/openstorm`, and `Resources/` for icons and fonts.
    - Zip with `ditto -c -k --keepParent OpenStorm.app OpenStorm-macos-arm64.zip`.
- Builds are unsigned until the owner adds his Apple developer certificate. Release notes tell users to run `xattr -dr com.apple.quarantine /Applications/OpenStorm.app`.
