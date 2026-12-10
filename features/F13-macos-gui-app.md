# F13 — Native macOS Desktop Client (`wells-app` / GPUI)

- **Phase**: Phase 3 (UI & Remote)
- **Status**: `in_progress`
- **Dependencies**: F06, F07
- **Crate**: `crates/wells-app`

## Goal
Build a native macOS desktop client using Rust + GPUI (mirroring `herdr-app`) that connects to `wells-core` over the Unix Domain Socket.

## Scope & Spec
- Native macOS window (Metal-accelerated via GPUI) with zero Electron/WebView overhead.
- Workspace organization required by ADR-0006 decision 4: Attention Sidebar, two-pane split, and session filter. Layout is stored in `~/.config/wells/layout.json`.
- Spaces, Tabs, and nested split trees are **deferred**. ADR-0006 does not require them; this item must not treat them as done.
- Closing the app never kills running agents in `wells-core`.

## Test Plan
- **Unit tests**:
  - Layout JSON round-trip, including unknown fields and refusal to overwrite a file that failed to parse.
  - Attention Inbox sorting and session filter.
  - Terminal scrollback, paste CR encoding, and measured cell fit.
  - Quote-aware command splitting.
  - JSON-RPC response id mismatch on the Unix socket client.
- **Integration tests**:
  - Client-daemon reconnection and state resync after daemon restart.
  - Commands queued while disconnected are replayed after reconnect.
  - A failed attach leaves the previous pane writer alive.
  - Dropping the client does not kill `wells-core` sessions and does not block forever.

## Definition of Done
- [ ] macOS `.app` bundle builds cleanly on Apple Silicon and passes layout/sync tests.
- [ ] Sidebar, two-pane split, and session filter round-trip through `layout.json`.
- [ ] Spaces and Tabs stay deferred per ADR-0006 (not part of this item's completion).
