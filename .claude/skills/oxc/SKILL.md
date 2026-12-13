---
name: oxc
description: How OpenStorm uses Oxc (oxc_parser, oxc_semantic, oxc_resolver, Oxlint, Oxfmt) at the pinned version. Read before touching storm-analysis or storm-lint-fmt; add each newly verified pattern.
---

# Oxc in OpenStorm

Oxc answers every question that needs syntax, scopes or the import graph, in process, without waiting on the type server. See SPEC.md "Language intelligence" for which feature goes to Oxc and which to the type server.

## Rules

- Confirm every API in the pinned source (`cargo fetch`, then `~/.cargo/registry/src/*/oxc_<crate>-<version>`) before using it; Oxc releases often and renames things.
- Pin all `oxc_*` crates to one exact version in `[workspace.dependencies]` (`=x.y.z`) and upgrade them together in a dedicated PR.
- ASTs live in an arena allocator per parse; keep results you store beyond the parse as owned data (symbols, ranges, paths), never AST references.
- Store ranges as byte offsets into the file text, and convert to line and column through `storm-buffer` only for display.
- Index work runs on background executors and is cancelled when the file changes again.
- `node_modules` is never indexed whole; resolve only the `.d.ts` files imports reach.
- Golden tests run on the pinned fixture repos (`cargo xtask fixtures`) and snapshot symbols, references and renames with insta.

## Pinned version

Recorded by the first task that adds Oxc: crate names, exact version, date checked.

## Verified patterns

Each entry: what it does, a minimal snippet, and the source file and line it was checked against. None yet.
