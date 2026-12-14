# OpenStorm: architecture spec

Dec 13, 2026 · Hariom Sharma · Source of truth: [spec doc](https://claude.ai/artifact/WXXRL6ikqxLRMoDbvriRFm)

## Goals and scope

v1 is a native macOS IDE for TypeScript, JavaScript, React and Node that keeps WebStorm's habits and stays inside a fixed resource budget with several projects open.

**Goals**

- WebStorm muscle memory: IntelliJ keymap, Search Everywhere (double Shift), Find Action, Alt+Enter, docked tool windows.
- Native all the way down: Rust core, GPUI on Metal, no webview, no JVM, no Electron.
- Five projects open at once with no fan noise.
- Every shipped feature is finished and tested. No half-built panels on main.

**v1 scope**

- Platform: macOS on Apple silicon.
- Languages: TS, TSX, JS, JSX, JSON, CSS, SCSS, HTML, Markdown.
- Ecosystem: Node, pnpm, npm, bun, Vite, Vitest, React.

**Not in v1**

- Other languages, database client, HTTP client, remote or SSH development, public plugin API, Windows and Linux builds, AI agent panel, collaboration.

## Performance budgets

These budgets are hard limits on an M-series MacBook, the reference machine, and get tightened once real numbers exist. CI fails a PR that regresses any metric by more than 5% against main, measured side by side on the same macOS runner; the runner is a shared VM slower than the reference, so it shows the budgets but does not gate them (D15). A milestone closes only when every budget is green on the reference MacBook.

| Metric | Budget | Measured by |
| --- | --- | --- |
| Cold start to usable window | < 300 ms | perf harness, no project |
| Open project to first highlighted file | < 500 ms | perf harness, excludes type-server warmup |
| Keystroke to paint, p99 | < 8 ms | frame timer, 1,000 typed characters |
| Scrolling a 10,000-line file | no dropped frames at 120 Hz | frame timer |
| Idle CPU, focused window | < 0.5% | sampled over 60 s |
| Idle CPU, background window | \~0% | sampled over 60 s |
| IDE memory, empty window | < 150 MB RSS | perf harness |
| Extra memory per open project | < 60 MB RSS | 5 fixture projects open, type servers excluded |
| Type servers alive | 1 per focused project | lifecycle test |
| Search Everywhere, first results | < 30 ms | 100 queries on a 50,000-file fixture |
| Find in Files, first results | < 300 ms | same fixture |
| Oxc index, 5,000-file project | < 2 s cold, < 10 ms per saved file | analysis benchmark |

## Architecture

```
IDE process (Rust, one for all open projects)
  UI: GPUI on Metal (editor, tool windows, Search Everywhere, IntelliJ keymap)
  Workspace (projects, files, settings)      LSP client     -> Type server (TS 7 now, tsrs later)
  Analysis (Oxc index on salsa)              Lint + format  -> tsgolint (type-aware rules, Go)
  Search (nucleo, ripgrep crates)            Debug client   -> vscode-js-debug (Node)
  Git (gix reads, git CLI writes)            Terminal (alacritty_terminal)

One type server per focused project; others stop after 5 min in the background.
```

The editor never waits on a child process: Oxc answers syntax and import questions in process, and the type server answers only type questions.

- **Threads:** the GPUI main thread handles input and painting only; analysis, search, Git and indexing run on background executors; each child process gets one reader thread.
- **IPC:** JSON-RPC over stdio for LSP and DAP. No sockets or HTTP inside the app.
- **Cancellation:** a background request is cancelled as soon as the cursor moves on or the file changes, so stale results never reach the screen.

## Language intelligence

Two layers answer every code question. Oxc runs in process and answers everything that needs syntax, scopes or the import graph, instantly. The type server (TypeScript 7 today, tsrs later) answers only what needs types, over LSP in a child process.

| Feature | Served by | Notes |
| --- | --- | --- |
| Highlighting | tree-sitter | incremental, per keystroke |
| File structure, breadcrumbs | Oxc parser + semantic |  |
| Go to File, Class, Symbol | own index (Oxc symbols) + nucleo | Search Everywhere |
| Go to definition | Oxc semantic + resolver first, type server for members | imports and local bindings never wait on types |
| Find usages | Oxc reference graph, type server for members and overrides |  |
| Rename | Oxc for bindings and exports, type server for members | preview before apply |
| Move file, update imports | Oxc resolver + import graph | preview, one undo |
| Optimize imports, unused imports | Oxc |  |
| Completion | type server, merged with Oxc local symbols | auto-imports from type server |
| Hover, quick docs, parameter info, inlay hints | type server |  |
| Type errors | type server diagnostics |  |
| Lint | Oxlint, type-aware rules via tsgolint or tsrs |  |
| Format | Oxfmt | on save and Reformat Code |
| Alt+Enter intentions | type server code actions + own Oxc quick fixes |  |

**Type server contract.** The IDE speaks plain LSP to the type server and uses no server-specific extensions, so swapping TypeScript 7 for tsrs is a settings change. tsrs becomes the default only after it passes the fixture suite (section 9).

## Language packs and plugins

Every language other than TypeScript arrives as a pack, and TypeScript itself is wired through the same seam from M0. The public plugin API stays internal until v2, so it never ships as a half-finished preview.

| Tier | What it is | Covers |
| --- | --- | --- |
| Language pack | TOML file + tree-sitter grammar and queries, no code | highlighting, outline, LSP, DAP, formatter, run templates, project markers |
| Engine | in-process Rust analyzer, built in | TS/JS through Oxc; others only where a mature Rust analyzer exists |
| WASM plugin | wasmtime component behind WIT interfaces | tool windows, framework inspections, custom actions, themes |

- A pack loads only when an open project has matching files; an unused pack costs no memory.
- Plugins run sandboxed with explicit grants (files, network, processes), a memory cap, and never on the UI thread.
- Every language server is a child process under the same lifecycle as the TS type server (section 5).

**Planned packs after v1**

| Language | Analysis | Lint, format | Limits |
| --- | --- | --- | --- |
| Python | [ty](https://github.com/astral-sh/ty) (Rust) | Ruff (Rust) |  |
| PHP | [Mago](https://github.com/carthage-software/mago) (Rust) + Phpactor or Intelephense for LSP | Mago |  |
| Kotlin, Java, Android | JetBrains Java and Kotlin LSP (JVM, needs IntelliJ Ultimate) |  | Gradle, adb, logcat and emulator through CLIs; no layout editor or profilers |

## Multi-project model

All projects share one process and one GPU context, and only the focused project is guaranteed a live type server. This is the fix for WebStorm's multi-project heat.

- **Shared once:** fonts and glyph atlas, tree-sitter grammars, theme, keymap, file watcher, thread pools.
- **Per project:** file view, Oxc index, Git handle, terminals, run sessions, at most one type server.
- **Type server lifecycle:** starts on the first type-dependent request, stops after 5 minutes in the background, restarts from its on-disk cache on focus.
- **Memory pressure:** on a macOS memory-pressure signal, stop background type servers first, then drop background indexes from memory.
- **Background indexing:** paused while a project is in the background; file events queue and apply on focus.
- **Default exclusions:** `node_modules` is never indexed whole (only `.d.ts` files that imports resolve to); `dist`, `build`, `.next`, `coverage` and `.turbo` are excluded.
- **Expected footprint:** about 150 MB + 60 MB per project + one type server.

## Crate map

Everything inside the IDE process is Rust. Only three pieces run outside it: the type server, tsgolint and the JS debug adapter.

| Layer | Crates | Notes |
| --- | --- | --- |
| UI | gpui, gpui-base, gpui-component (via [gpui-kit](https://github.com/longbridge/gpui-kit)) | Metal renderer; pin one version |
| Text buffer | ropey | own sum-tree rope later if profiling asks |
| Syntax | tree-sitter + TS, JS, CSS, JSON, HTML grammars | C core, Rust bindings |
| JS/TS analysis | oxc\_parser, oxc\_semantic, oxc\_resolver | [Oxc](https://oxc.rs), MIT |
| Lint, format | oxc linter (Oxlint), Oxfmt | type-aware rules via tsgolint (Go) |
| Types | TypeScript 7 language server; [tsrs](https://github.com/oxc-project/tsrs) later | child process over LSP |
| Incremental index | salsa | same engine as rust-analyzer |
| LSP client | lsp-types, async-lsp |  |
| Fuzzy matching | nucleo | from Helix |
| Search | ignore, grep-searcher, grep-regex | ripgrep internals |
| File watching | notify | FSEvents on macOS |
| Git | gix (gitoxide) for reads, git CLI for writes |  |
| Terminal | alacritty\_terminal | rendered in GPUI |
| Debugger | own DAP client + vscode-js-debug | adapter runs on Node |
| Settings, keymap | serde, toml | IntelliJ keymap imported from intellij-community (Apache 2.0) |

**License rule:** GPUI and gpui-kit are Apache 2.0. Most of Zed's editor crates are GPL, so they are read for ideas and never copied.

## Features

v1 is the set needed to replace WebStorm on one real project every day. Nothing else ships until that set is done.

**v1**

- [ ] Window: project tree, editor tabs, splits, docked tool windows (Project, Terminal, Git, Problems, Run, Find)
- [ ] Editor: IntelliJ keymap, multi-caret, folding, bracket matching, soft wrap, large-file mode
- [ ] Search Everywhere, Go to File, Class, Symbol and Action, Recent Files
- [ ] Find and Replace in Files
- [ ] Navigation: go to definition, find usages, back and forward, breadcrumbs
- [ ] Refactoring: rename, move file with import updates, extract variable and function
- [ ] Alt+Enter intentions, quick fixes, Optimize Imports
- [ ] Completion, parameter info, quick docs, inlay hints
- [ ] Problems view: type errors and Oxlint
- [ ] Format on save and Reformat Code (Oxfmt)
- [ ] Git: status, gutter diff, commit dialog, log, blame, branches, side-by-side diff
- [ ] Terminal
- [ ] Run configurations: package scripts, Node files, Vitest with gutter run icons
- [ ] Debugger for Node and Chrome: breakpoints, stepping, variables, watches, console
- [ ] Local History
- [ ] Settings: keymap, light and dark themes, fonts

**Later**

- Three-way merge tool, HTTP client, database tools, Docker
- Vue, Svelte, Angular
- WASM plugins, Windows and Linux builds
- Coverage, profiler, spellcheck, AI agents

**Never**

- JVM, webview or Electron anywhere in the app
- Compatibility with IntelliJ plugins

## Repo layout

One Cargo workspace with one crate per layer, so the agent can change one layer without touching others.

```
ide/
  Cargo.toml          workspace, pinned toolchain
  CLAUDE.md           agent rules (section 10)
  SPEC.md             this doc, exported
  TASKS.md            ordered task queue
  crates/
    app/              binary: windows, menus, action dispatch
    ui/               components on gpui-base, theme tokens
    editor/           buffer, display map, cursors, folding, painting
    syntax/           tree-sitter highlighting
    workspace/        projects, file view, watcher, settings, keymap
    analysis/         Oxc index on salsa: symbols, references, imports
    lsp/              LSP client, type-server lifecycle
    lint_fmt/         Oxlint and Oxfmt
    search/           Search Everywhere, Find in Files
    git/              gix reads, git CLI writes, diffs
    terminal/         alacritty_terminal view
    run/              run configurations, Vitest
    debug/            DAP client
    perf/             perf harness and benchmarks
  fixtures/           real TS repos pinned by commit
  xtask/              build, bench, release
```

## Testing and perf gates

Every PR passes correctness tests on Linux and the perf gate on an Apple-silicon macOS runner before merge.

- **Unit tests:** per crate, cargo nextest, plus clippy and rustfmt.
- **Analysis golden tests:** snapshot symbols, references, renames and import moves on pinned fixture repos (insta).
- **Type-server tests:** run against a pinned TypeScript 7 binary; the same suite qualifies tsrs.
- **UI tests:** headless GPUI tests (`gpui::test`) for views, keymap dispatch and tool windows.
- **Perf harness:** scripted sessions (cold start, open fixture, type 1,000 characters, scroll 10,000 lines, 100 Search Everywhere queries, 5 projects open) recording RSS, CPU and frame times against the main baseline.
- **Fixtures:** a Vite React app, a pnpm monorepo, a Node API and one 50,000-file stress repo, all pinned by commit.
- **Where it runs:** correctness on Linux (cloud agent and CI); rendering and perf regressions on a macOS runner, against main on the same runner; budgets and a manual pass on the MacBook before each milestone closes (D15).

## Delivery system

The OpenStorm agent delivers continuously under D13 and D17. It works on independent tasks while CI runs and merges only through the gate. CLAUDE.md holds the loop, `.claude/agents` holds the review and implementation checklists, and `.claude/skills` holds verified procedures.

| Checklist | Job |
| --- | --- |
| Orchestrator | recover delivery state, gate open PRs, prepare independent batches, merge |
| Implementer | builds one task in its own worktree and opens its PR |
| Reviewer | review the exact head; post `REVIEW APPROVE <sha>` or `REVIEW CHANGES <sha>` |
| Perf guard | checks budget-sensitive PRs; posts `PERF OK <sha>` or `PERF FAIL <sha>` |
| Planner | splits the next milestone into PR-sized, maximally independent tasks |

**Merge rule:** every CI check green, `REVIEW APPROVE` on the head commit, and `PERF OK` on it when perf guard is required.

**Test layers:** unit and property (proptest), snapshot (insta), headless UI (GPUI test context), golden fixtures (pinned real repos), type server integration (pinned TypeScript 7), benchmarks and perf harness (macOS CI).

## Milestones

| Phase | Scope | Gate |
| --- | --- | --- |
| M0 Foundations | window, buffer, tree-sitter, perf harness, CI gates | budgets green |
| M1 Daily editor | IntelliJ keymap, tabs, splits, Search, Find, terminal, format | budgets green |
| M2 TS smarts | Oxc index, go to, usages, rename, imports, TS 7 LSP, Oxlint | budgets green |
| M3 Git + run | status, diff, commit, blame, run configs, Vitest gutter | budgets green |
| M4 Switch over | js-debug, Local History, server lifecycle, daily use | 2 weeks without WebStorm |

The phases close in order once their gates pass. Planning and implementation can proceed across phases when the task dependencies are ready, including while owner validation is pending (D17). TASKS.md holds the current delivery queue.

## Risks and open questions

The biggest risk is refactoring depth: WebStorm-grade refactors go beyond what the TypeScript language server offers, and each one needs its own Oxc-based implementation.

**Risks**

- **Refactoring depth:** extract component, change signature and safe delete need custom work. Mitigation: v1 ships only the refactors in section 7.
- **GPUI is pre-1.0:** upstream API churn. Mitigation: pin one gpui-kit version and upgrade on purpose.
- **tsrs is experimental:** TypeScript 7 stays the default until tsrs passes the fixture suite.
- **Debugger needs Node:** vscode-js-debug is the only practical adapter.
- **Agent churn:** a high volume of agent-written code is what made OpenIDEA hard to trust. Mitigation: small tasks, an exact-head review of every PR, perf gates, and the owner's daily-use gate.

**Open questions**

- [ ] Product name and GitHub repo (private, under which account)
- [ ] Personal tool or open source (affects NOTICE for IntelliJ keymap and icons)
- [ ] Which 2 or 3 of your real repos become fixtures
- [ ] Agent cadence and your PR review rhythm

## Sources

- [tsrs status, The New Stack](https://thenewstack.io/cloudflare-rust-typescript-tsrs/)
- [tsrs repository](https://github.com/oxc-project/tsrs)
- [Oxc](https://oxc.rs)
- [gpui-kit](https://github.com/longbridge/gpui-kit)
- [OpenIDEA repository](https://github.com/l0ng-ai/openidea), reviewed for comparison
