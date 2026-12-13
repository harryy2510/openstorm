---
name: oxc
description: How OpenStorm uses Oxc (oxc_parser, oxc_semantic, oxc_resolver, Oxlint, Oxfmt) at the pinned version. Read before touching storm-analysis or storm-lint-fmt; add each newly verified pattern.
---

# Oxc in OpenStorm

Oxc answers every question that needs syntax, scopes or the import graph, in process, without waiting on the type server. See SPEC.md "Language intelligence" for which feature goes to Oxc and which to the type server.

## Rules

- Confirm every API in the pinned source before using it; Oxc releases often and renames things.
- ASTs live in an arena allocator per parse; keep results you store beyond the parse as owned data (symbols, ranges, paths), never AST references.
- Index work runs on background executors and is cancelled when the file changes again.
- `node_modules` is never indexed whole; resolve only the `.d.ts` files imports reach.

## Pinned version

Recorded by the first task that adds Oxc.

## Verified patterns

Each entry: what it does, a minimal snippet, and the source file and line it was checked against.
