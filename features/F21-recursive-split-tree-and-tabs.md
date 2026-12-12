# F21 — `wells-app` True Recursive Split Tree & Native Terminal Tabs

- **Phase**: Phase 4 (Agent-Native & Polish)
- **Status**: `todo`
- **Dependencies**: F20
- **Crate**: `crates/wells-app`
- **ADR**: [ADR-0013](../docs/adr/ADR-0013-recursive-split-tree-and-native-tabs.md)

## Goal
Replace the rigid `Single | Split | Grid 2x2` mode switcher in `wells-app` with a true macOS terminal experience: infinitely nestable recursive split panes (`⌘D` split right, `⌘⇧D` split down, draggable dividers), native workspace tabs (`⌘T`, `⌘1`–`⌘9`), pane focus navigation (`⌘[` / `⌘]` / `⌘⌥Arrows`), and `⌘W` smart pane/tab closing that preserves background daemon sessions.

## Scope & Spec
1. **Recursive Split Tree & Tab Model (`crates/wells-app/src/layout.rs`)**:
   - `PaneId(u64)`, `SplitAxis::{Horizontal, Vertical}`, recursive `SplitNode::{Leaf, Split}`, and `WorkspaceTab { id, title, root, focused_pane }`.
   - Seamless backwards-compatible migration when loading F13/F20 `layout.json` files (`pane_mode`, `pane_sessions`, `split`, `split_enabled`) while preserving unknown fields.
   - Tree operations: `split_pane(axis)`, `close_pane(pane_id)` (promotes sibling), `set_split_ratio(path, ratio)` (clamped `[0.15, 0.85]`), `cycle_focus(delta)`, `navigate_focus(direction)`.
2. **Dynamic Pane Backend (`crates/wells-app/src/backend.rs`)**:
   - Key pane attachments, streams, resizes, and input by `PaneId` (`HashMap<PaneId, ...>`) supporting arbitrary pane counts cleanly.
   - Add `BackendCommand::SpawnIntoPane { pane_id, name, command, cwd, cols, rows }` which spawns a session via daemon and immediately attaches it to `pane_id`.
   - Clean `DetachPane { pane_id }` on pane/tab close without killing daemon sessions.
3. **Native Terminal UX (`crates/wells-app/src/ui.rs`, `main.rs`, `state.rs`)**:
   - Remove the fixed `Single | Split | Grid 2x2` switcher from the titlebar; replace with clean Split Right (`⌘D`) / Split Down (`⇧⌘D`) icon/text actions.
   - Wire `⌘D` (split right + auto-spawn shell in focused pane's `cwd`), `⌘⇧D` (split down + auto-spawn shell in focused pane's `cwd`), `⌘T` (new tab + auto-spawn shell in current `cwd`), `⌘W` (close focused pane -> close tab -> close window, detaching only), `⌘⇧W` (kill focused session + close pane), `⌘1`–`⌘9` (switch tabs), `⌘[` / `⌘]` and `⌘⌥←/→/↑/↓` (move pane focus).
   - Render workspace Tab Bar (tab title, Needs You badge dot, `+` new tab button, `×` close button) alongside Team filter chips.
   - Render interactive draggable split dividers between split branches (drag to resize ratio, double-click to reset `0.5`).
   - Update `crates/wells-app/src/main.rs` so `cmd-w` is handled by `WellsAppView` (closing pane -> tab -> window) rather than unconditionally closing the whole window!

## Test Plan
- **Unit tests**:
  - Recursive `SplitNode` splits (3+ levels deep, mixed horizontal/vertical), sibling promotion on close, ratio clamping, focus cycling & directional navigation, `WorkspaceTab` management, and F13/F20 `layout.json` migration + v3 round-trip.
- **Integration tests**:
  - `TestSandbox` `app_daemon_sync`: `SpawnIntoPane` spawns a session inheriting `cwd` and streams directly into the target `PaneId`; splitting into 3 panes attaches all 3 concurrently; closing one pane detaches it while keeping its daemon session alive!
  - `./scripts/bundle-macos-app.sh` builds cleanly on Apple Silicon.

## Definition of Done
- [ ] Rigid `Single | Split | Grid 2x2` mode switcher removed and replaced by recursive split tree + native tabs.
- [ ] `⌘D`, `⌘⇧D`, `⌘T`, `⌘W`, `⌘⇧W`, `⌘[`/`⌘]`, `⌘⌥Arrows`, `⌘1`–`⌘9`, and draggable split dividers work cleanly.
- [ ] Unit tests, integration tests, and `.app` bundle build pass via `./scripts/verify.sh`.
