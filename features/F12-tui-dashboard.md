# F12 — Terminal UI Dashboard (`wells-tui`)

- **Phase**: Phase 3 (UI & Remote)
- **Status**: `pending`
- **Dependencies**: F06, F07
- **Crate**: `crates/wells-tui`

## Goal
Build a lightweight terminal UI dashboard (`ratatui`) connecting over the Unix socket to display an **Attention Inbox** sidebar (grouped by `blocked` / `working` / `done` / `idle`) and live terminal pane previews.

## Scope & Spec
- Connects to `wells-core` via `events.subscribe` and `session.read` / `session.attach`.
- Sidebar highlighting sessions needing input (`blocked` / `error`) at the top.
- Quick actions: spawn new session, jump/attach to selected session, send quick reply, kill/rm exited sessions.

## Test Plan
- **Unit tests**:
  - Attention inbox sorting & state-model reducer tests (`ratatui::backend::TestBackend` snapshot assertions).
- **Integration tests**:
  - Drive TUI state against live daemon with mock agents transitioning states.

## Definition of Done
- [ ] TUI renders live session states cleanly and passes headless `TestBackend` tests.
