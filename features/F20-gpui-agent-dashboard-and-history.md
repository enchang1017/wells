# F20 — `wells-app` (GPUI) Upgrade: Agent Icons, Team Tabs/Grid, Agent Panel & History Revive

- **Phase**: Phase 4 (Agent-Native & Teams)
- **Status**: `todo`
- **Dependencies**: F16, F18
- **Crates**: `crates/wells-app`
- **ADR**: [ADR-0012](../docs/adr/ADR-0012-agent-dashboard-panel-history-ui.md)

## Goal
Upgrade the native macOS GPUI desktop client (`wells-app`) into a full Cross-Agent Team Command Center with brand Agent Icons & Team Lead badges, Team Tabs + `Single / 2-Pane / 2x2 Grid` layouts, a top Needs You Banner with inline Quick Reply, a dockable Agent Inspector Panel (with session hash & copyable resume command), and a searchable Agent History & Team Revive drawer.

## Scope & Spec
1. **Agent Icons & Team Hierarchy Sidebar**:
   - Render crisp per-agent badges/icons & accent colors (`agy`, `claude`, `codex`, `grok`, `gemini`, `cursor`, `opencode`, `shell`) from `wells-core::adapters`.
   - Group sidebar by Team with `LEAD` badge on the Team Lead and indented workers, plus `Solo` group.
2. **Team Tabs & Multi-Pane Grid**:
   - Top Team Tabs (`All` + each active Team) and layout switcher (`Single`, `Split (2)`, `Grid (2x2)`).
   - Persist `active_team_tab`, `pane_mode`, `inspector_open`, and pane assignments in `~/.config/wells/layout.json` while preserving unknown fields and remaining backwards-compatible with F13 `layout.json`.
3. **Needs You Banner & Quick Reply**:
   - Prominent top Needs You bar whenever any session is `Blocked` (showing agent icon, team, reason, inferred indicator, wait duration, one-click Focus, choice buttons, and inline reply submission via `session.quick_reply`).
4. **Dockable Agent Inspector Panel**:
   - Right-side collapsible panel showing selected agent's identity, role, team, `agent_session_hash`, synthesized native resume command (with copy action), `cwd` + cached git branch/dirty summary, status audit timeline, and quick actions (`Revive`, `Promote Lead`, `Kill`).
5. **Agent History & Team Revive Drawer**:
   - Searchable history drawer backed by `SessionStore` and `TeamStore` with one-click **Revive Session** and **Revive Team** actions.

## Test Plan
- **Unit tests**:
  - `layout.json` v2 round-trip and backwards compatibility with F13 `layout.json` (plus unknown-field preservation).
  - Team Tab filtering, 2x2 Grid pane assignment, Team Tree sidebar sorting, Needs You banner priority, Inspector ViewModel, and History search/filtering.
- **Integration tests**:
  - `wells-app` backend against real `TestSandbox` daemon: team hierarchy sync, `session.quick_reply` dispatch, history loading, and single-session + whole-team revive.
  - `./scripts/bundle-macos-app.sh` builds cleanly on Apple Silicon.

## Definition of Done
- [ ] Agent Icons, Team Tabs/Grid, Needs You Quick Reply, Agent Inspector Panel, and History Revive drawer implemented in `wells-app`.
- [ ] Unit, integration, and `.app` bundle checks pass via `./scripts/verify.sh`.
