# F62 — Full-Surface GUI Interactive Click, Shortcut & Native Metal Smoke Regression

- **Phase**: Phase 6 (Workspace Stabilization & Regression)
- **Status**: `todo`
- **Dependencies**: F26, F60, F61
- **Crates**: `crates/wells-app`
- **ADR**: [ADR-0016](../docs/adr/ADR-0016-e2e-gui-click-shortcut-regression.md)

## Goal
Build a comprehensive, automated GUI regression suite that exercises every primary on-screen button and keyboard shortcut in `Wells.app`—both headlessly on every `pre-commit`/CI run (Tier 1) and inside a real macOS AppKit + Metal window connected to an isolated `TestSandbox` daemon (Tier 2)—so UI/UX changes never silently break buttons, shortcuts, focus routing, or crash the user's screen.

## Scope & Spec
1. **Stable Interactive Hit Targets (`crates/wells-app/src/ui.rs` & `ui/*`)**:
   - Ensure every primary interactive control (header search/settings/new/split buttons, titlebar blank drag/double-click zone, workspace tab strip & close buttons, sidebar team/session/dashboard/workflow entries, Needs You banner/choices/reply, Inspector, History, Agents panel, Settings toggles, pane close controls) exposes deterministic GPUI `debug_bounds` / stable IDs for hit-target clicking without brittle hardcoded pixel coordinates.
2. **Tier 1 — Headless Full-Surface Click & Shortcut Regression Suite (`crates/wells-app`, always-on in `pre-commit` & CI)**:
   - Exercise real GPUI `VisualTestContext` mouse clicks (at laid-out element bounds), double-clicks, scroll events, and keyboard shortcuts across populated multi-team + standalone + Needs You + History states:
     - Header & titlebar: blank double-click zoom, Search icon (`⌘P`), Settings gear (`⌘,`) + every preference toggle + persistence, Inspector (`⌘I`), History (`⌘H`), Agents panel, New Session (`⌘N`).
     - Splits & Tabs: Split Right (`⌘D`), Split Down (`⌘⇧D`), New Tab (`⌘T`), Tab switch (`⌘1`/`⌘2`), Focus cycle (`⌘[`/`⌘]`), Close Pane (`⌘W`) + sidebar dismissal & restore (`F60`), pane/tab `×` click.
     - Sidebar & Team Views: switch between Terminal, Team Dashboard, Team Workflow, and different sessions; verify zero keystroke leakage to hidden PTYs while modals or auxiliary views are active.
     - Terminal interactions & Responsive stress: mouse drag selection + `⌘C`, `⌘A`, scroll wheel, resize between wide (`1440×900`) and narrow (`720×520`) viewports while opening/closing overlays with zero panics and valid hit bounds.
     - Live `TestSandbox` daemon round-trip: real `WellsAppView` wired to an isolated daemon verifying spawn, output render, quick reply, and clean zero-leak teardown.
3. **Tier 2 — Native macOS AppKit + Metal Interactive E2E Smoke Runner (`wells-gui-visual e2e` + `scripts/gui-visual.sh e2e`)**:
   - Extend `crates/wells-app/src/bin/gui_visual.rs` with `e2e [--out-dir <DIR>]` mode:
     - Starts an isolated `TestSandbox` `wells-core` daemon (never touching personal user state) with live mock sessions & team metadata.
     - Opens a real macOS AppKit + Metal `WellsAppView` window (`1280×820`) and steps through real clicks and shortcuts across all core surfaces (Live Workspace, Splits/Tabs, `⌘P` Quick Go-To, `⌘,` Settings, Inspector/Agents, History, Narrow Responsive layout).
     - Captures real Metal `window.render_to_image()` PNG screenshots for every step, asserts every frame is non-empty and non-uniform (not blank/black/crashed), saves screenshots for visual inspection, and verifies clean shutdown with zero `/tmp/w-*` leaks.
   - Update `scripts/gui-visual.sh` (`headless` runs the full Tier 1 GUI regression suite; `e2e` runs Tier 2 native Metal interactive smoke) and `docs/gui-testing.md`.

## Test Plan
- **Tier 1 (Unit / Headless GPUI Regression — runs in `verify.sh` & CI)**:
  - Dedicated `gui_regression` `#[gpui::test]` test suite covering every button click, shortcut, modal/focus guard, responsive resize, and live `TestSandbox` daemon interaction.
- **Tier 2 (Native macOS AppKit + Metal E2E Smoke)**:
  - Run `./scripts/gui-visual.sh e2e` on macOS, confirm all steps pass with exit code 0, zero leaks, and visually inspect the captured Metal PNG screenshots.

## Definition of Done
- [ ] Tier 1 full-surface button-click & shortcut GPUI regression suite passes in `cargo test -p wells-app --lib` and `./scripts/verify.sh`.
- [ ] Tier 2 `./scripts/gui-visual.sh e2e` launches a real isolated macOS Metal window, clicks through every core surface & shortcut, verifies non-blank rendered frames, and exits cleanly with zero leaks.
- [ ] `docs/gui-testing.md` and `scripts/gui-visual.sh` updated and verified.
