# GPUI GUI Regression & Interactive Verification

Wells uses a two-tier GUI verification architecture (see [ADR-0016](adr/ADR-0016-e2e-gui-click-shortcut-regression.md)) so UI changes cannot silently break buttons, shortcuts, focus routing, or crash the macOS Metal surface.

## Tier 1 — Headless Full-Surface Interactive Regression (`headless` / CI)

Run:

```bash
./scripts/gui-visual.sh headless
```

This runs the deterministic GPUI `VisualTestContext` regression suite (`crates/wells-app/src/ui/gui_regression.rs` + modal focus checks), which is also executed automatically on every `pre-commit`, `./scripts/verify.sh`, and GitHub Actions CI run (`cargo test --workspace --lib --bins`).

Coverage includes:

- **Header & Titlebar**: actual laid-out hit-target clicks on Search (`⌘P` / `⌘⇧P`), Settings (`⌘,`), Agents (`⌘⇧A`), Inspector (`⌘I`), History (`⌘Y`), Open Folder / Launcher (`⌘N`), Wells Skill, and blank titlebar double-click zoom (verifying button double-clicks never trigger zoom).
- **Settings & Persistence**: clicking every preference toggle (`sidebar`, `inspector`, `compact`), verifying live layout state updates, sidebar restore button, and atomic `layout.json` round-trip persistence.
- **Splits, Tabs & Close (`F60`)**: `⌘D`, `⌘⇧D`, `⌘T`, `⌘1`/`⌘2`, `⌘⌥←`/`⌘⌥→`, `⌘[`/`⌘]`, `⌘W` sidebar dismissal & navigation restore, plus direct clicks on tab `+`, tab `×`, and pane `×`.
- **Sidebar, Team Views & Input Isolation**: clicking Team Dashboard, Team Workflow, Agents entries, Lead/Worker/Standalone sessions, and Needs You banner choices / quick reply; verifying zero leaked keystrokes or wheel events to hidden PTYs while overlays or auxiliary views are open.
- **Terminal Selection, Scroll & Responsive Stress**: wheel scroll + `↓ Bottom`, mouse-drag text selection + `⌘C`, `⌘A`, and viewport resizing across wide (`1440×900`), standard (`1280×820`), and narrow (`720×520`) layouts.
- **Live `TestSandbox` Daemon Round-Trip**: real `WellsAppView` connected to an isolated `wells-core` daemon spawning real PTYs, verifying live output rendering, quick reply echo, splits, tabs, inspector, and zero-leak teardown.

## Tier 2 — Native macOS AppKit + Metal Interactive E2E Smoke (`e2e`)

On a macOS desktop session (Aqua window server), run:

```bash
./scripts/gui-visual.sh e2e [out-dir]
```

Default output directory is `/tmp/wells-gui-e2e`. The runner:

1. Starts a completely isolated `wells-core` daemon under `/tmp/w-e2e-*` (`WELLS_DISABLE_NOTIFICATIONS=1`, never touching personal sessions or the user's running daemon) and seeds a live Team (Lead + Worker).
2. Opens a real macOS AppKit + Metal `WellsAppView` window (`1280×820`) on the main thread.
3. Dispatches real GPUI clicks (at laid-out hit-target centers) and keyboard shortcuts across 7 core surfaces, capturing real Metal `window.render_to_image()` PNGs and validating non-empty, non-uniform frame content at every step:
   - `01-workspace-live.png` — Live workspace with team sidebar & active terminal
   - `02-split-and-tabs.png` — `⌘D` split + `⌘T` tab + `⌘1`
   - `03-quick-nav-palette.png` — Search icon / `⌘P` Quick Go-To palette
   - `04-settings-panel.png` — Settings gear / `⌘,` + live toggle
   - `05-inspector-and-agents.png` — Inspector panel + Agents overlay
   - `06-history-drawer.png` — History & Team Revive drawer
   - `07-narrow-responsive.png` — Narrow responsive layout (`720×520`)
4. Shuts down the isolated daemon, removes its `/tmp/w-e2e-*` sandbox directory, and exits non-zero if any step or cleanup check fails.

## Git view capture (`git`)

`./scripts/gui-visual.sh git [out-dir]` (default `/tmp/wells-git-visual`) runs `wells-git-visual`: it seeds two repositories under `/tmp/w-gv-*` with a sandbox `GIT_CONFIG_GLOBAL` (branches, merges, an octopus merge, annotated and lightweight tags, a local bare `origin`, a stash, a dirty tree, and a second repository stopped in a merge conflict), opens a `1440×900` Metal window that never starts a daemon, and saves:

- `01-graph-overview.png` — graph, WIP row, ref pills and sidebar
- `02-commit-selected.png` — a selected merge commit and its details
- `03-wip-staging.png` — the staging area and commit box
- `04-diff-unified.png` / `05-diff-split.png` — a working-tree diff with hunk buttons, unified and side by side
- `06-context-menu.png` — a commit's right-click menu
- `07-search.png` — search with the current match selected
- `08-commit-diff-split.png` — a commit's file diff side by side
- `09-conflict-banner.png` — the merge-conflict banner and resolution actions

The sandbox is removed on exit. Run it with a scratch `HOME`, `WELLS_STATE_DIR`, `WELLS_LOG_DIR`, `WELLS_SOCKET` and `WELLS_CONFIG_DIR` to keep it away from personal state.

## Static Native Baseline Comparison (`native` / `update`)

On macOS, run `./scripts/gui-visual.sh native` to compare a disconnected empty workspace against `crates/wells-app/tests/gui-baselines/workspace-empty.png` (mismatches write `/tmp/wells-f26-visual-diff.png`). To intentionally refresh that baseline after reviewing UI changes, run `./scripts/gui-visual.sh update`.
