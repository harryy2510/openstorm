---
name: gpui
description: Verified patterns for building OpenStorm UI with GPUI and gpui-kit at the pinned version. Read before touching storm-app, storm-editor, storm-workspace or any UI crate; add each newly verified pattern.
---

# GPUI in OpenStorm

GPUI changes fast upstream, so blog posts, Zed's own code and older examples are often wrong for our pinned version. Every pattern here was checked against the pinned source.

## Rules

- Confirm every API in the pinned source (`cargo fetch`, then `~/.cargo/registry/src` or `~/.cargo/git/checkouts`) before using it.
- The main thread handles input and painting only. Spawn analysis, IO and search on the background executor and drop results that are stale.
- Never copy code from Zed's GPL crates; GPUI itself and gpui-kit are Apache 2.0.

## Pinned version

Recorded by T1 (crate, version or git rev, date checked).

## Verified patterns

Each entry: what it does, a minimal snippet, and the source file and line it was checked against.

## Linux build

The system packages GPUI needs on Linux, kept in sync with `.github/workflows/ci.yml`.
