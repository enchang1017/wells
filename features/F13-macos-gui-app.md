# F13 — Native macOS Desktop Client (`wells-app` / GPUI)

- **Phase**: Phase 3 (UI & Remote)
- **Status**: `pending`
- **Dependencies**: F06, F07
- **Crate**: `crates/wells-app`

## Goal
Build a native macOS desktop client using Rust + GPUI (mirroring `herdr-app`) that connects to `wells-core` over the Unix Domain Socket.

## Scope & Spec
- Native macOS window (Metal-accelerated via GPUI) with zero Electron/WebView overhead.
- Workspace organization: Spaces, Tabs, Split Panes, and unified Agent Attention Sidebar.
- Agent-extensible local layout config (`~/.config/wells/layout.json`).
- Closing the app never kills running agents in `wells-core`.

## Test Plan
- **Unit tests**:
  - Layout tree (split/merge/focus/serialize) and workspace state reducer tests.
- **Integration tests**:
  - Client-daemon reconnection and state resync after daemon/client restart.

## Definition of Done
- [ ] macOS `.app` bundle builds cleanly on Apple Silicon and passes layout/sync tests.
