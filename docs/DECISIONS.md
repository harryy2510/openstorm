# Decisions

One entry per decision that SPEC.md does not already make. Newest first.

Format: `## D<n> <title> (<date>)`, then context, decision and consequences in a few lines each.

## D4 Editor layout on a monospace grid (2026-12-13)

- Context: T3 needs caret placement and click hit-testing that headless tests can check without a real text system.
- Decision: the editor lays text out on a grid of one cell per char, sized from the bundled JetBrains Mono advance; layout math lives in `storm-editor/src/layout.rs` with no GPUI types.
- Consequences: wide glyphs from fallback fonts (CJK, emoji) and tabs can drift from the caret until a later task measures shaped lines.

## D3 GPUI through gpui-kit (2026-12-13)

- Context: we need a native, GPU-rendered UI without a webview.
- Decision: GPUI, pulled in through Longbridge's gpui-kit (Apache 2.0), pinned to one version.
- Consequences: upgrades are deliberate PRs; Zed's GPL editor crates are never copied.

## D2 Unattended delivery with a two-key gate (2026-12-13)

- Context: the owner wants the build to run overnight without waiting for his review.
- Decision: hourly cloud runs fan out up to 3 parallel Implementers; a PR merges only with green CI and a Reviewer approval for its head commit, plus Perf guard for budget-sensitive crates.
- Consequences: review quality rests on the Reviewer and the tests, so both are held to the bar in `.claude/agents/reviewer.md` and `.claude/skills/testing`.

## D1 Name: OpenStorm (2026-12-13)

- Context: the name should say "open WebStorm" without using JetBrains trademarks.
- Decision: OpenStorm, with a not-affiliated notice in the README.
- Consequences: never use JetBrains, WebStorm or IntelliJ in product names, crate names or the UI.
