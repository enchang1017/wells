# F19 — `wells-tui` Upgrade: Team Tree Dashboard, Agent Panel, Quick Reply & History

- **Phase**: Phase 4 (Agent-Native & Teams)
- **Status**: `done`
- **Dependencies**: F16, F18
- **Crates**: `crates/wells-tui`
- **ADR**: [ADR-0012](../docs/adr/ADR-0012-agent-dashboard-panel-history-ui.md)

## Goal
Upgrade `wells-tui` (`wells ui`) from a flat session list into an operator-grade Cross-Agent Team Dashboard featuring a Team Lead/Worker tree, Agent Icons & colors, a Needs You Quick-Reply bar, a toggleable Agent Inspector Panel (showing session hash, resume command, git status, and timeline), and a History & Revive overlay.

## Scope & Spec
1. **Team Tree Sidebar & Agent Badges**:
   - Group sessions by Team (showing `👑 LEAD` node + indented worker nodes) with a `Solo` section for standalone sessions.
   - Render per-agent icon glyph & accent color from `wells-core::adapters`, plus status indicator and wait timer for `Needs You` sessions.
2. **Needs You Priority Strip & Inline Quick Reply (`r`)**:
   - Highlight active `Needs You` sessions at the top with reason & wait duration.
   - Press `r` to open inline Quick Reply input (supporting numbered shortcuts for suggested `choices` or free-text reply via `session.quick_reply`).
3. **Toggleable Agent Inspector Panel (`i`)**:
   - Shows agent kind, team & role, `agent_session_hash`, synthesized native resume command, `cwd` & cached git branch/dirty summary (fetched off the render loop), and recent status transition timeline.
4. **History & Revive Overlay (`H`)**:
   - Browse persisted sessions & teams from `SessionStore` / `TeamStore` with live text filter.
   - Press `Enter` to revive the selected historical session (or whole team) directly via the live daemon.

## Test Plan
- **Unit tests**:
  - Team tree grouping & deterministic ordering (Needs You priority, Lead before Workers, Solo group).
  - Quick Reply mode state machine (open, choice shortcut, free-text submit, cancel).
  - Inspector panel formatting (with/without session hash & git summary) and History filter/selection state.
  - `ratatui::backend::TestBackend` rendering smoke tests for all modes (Dashboard, Inspector open, Quick Reply active, History overlay).
- **Integration tests**:
  - Live `TestSandbox` daemon sync: spawn a team (`lead` + `worker`), trigger `Needs You`, submit Quick Reply through TUI driver/backend, and revive an exited session from history.

## Definition of Done
- [x] Team Tree, Agent Badges, Needs You Quick Reply, Agent Panel, and History Revive overlay implemented in `wells-tui`.
- [x] Unit and integration tests pass via `./scripts/verify.sh`.
