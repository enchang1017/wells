# F16 — Cross-Agent Team Engine, History & Fast Revive

- **Phase**: Phase 4 (Agent-Native & Teams)
- **Status**: `done`
- **Dependencies**: F15
- **Crates**: `crates/wells-core`, `crates/wells-cli`
- **ADR**: [ADR-0011](../docs/adr/ADR-0011-cross-agent-teams-skills-and-needs-you.md)

## Goal
Enable a single Team Lead session (e.g., `agy`) to create and orchestrate a heterogeneous cross-agent team (`claude`, `codex`, `grok`, `gemini`, etc.) with structured hierarchy, cross-agent messaging/handoff, optional git worktree isolation, reusable Team Recipes, searchable session/team history, and one-command native session/team revival using persisted session hashes.

## Scope & Spec
1. **Team Store & Engine (`wells-core::team`)**:
   - Durable `<state_dir>/teams/<team_id>.json` (`TeamRecord`) with atomic JSON writes and `<state_dir>/teams/<team_id>.messages.jsonl` team mailbox log.
   - Team hierarchy builder combining live daemon sessions and persisted `SessionRecord`s.
   - Team Recipe loader (`~/.config/wells/teams/<recipe>.json`).
   - Git worktree helper for `--worktree` isolated worker spawning.
2. **History & Fast Revive (`wells-core::persist` / `wells-core::team`)**:
   - Query historical sessions across `<state_dir>/sessions/` with filters (`agent_kind`, `team`, `cwd` substring, `limit`).
   - Single-session native revive (`build_resume_command` using persisted `agent_session_hash`) and whole-team revive (revive lead first, then workers, preserving team linkage and roles).
3. **CLI Commands (`wells-cli`)**:
   - `wells team create <name> [--lead <target>] [--cwd <dir>] [--json]`
   - `wells team ls [--all] [--json]`
   - `wells team status <team> [--json]`
   - `wells team spawn <team> --agent <kind> [--name <name>] [--role worker|lead] [--task <desc>] [--worktree] [--json] [-- <cmd...>]`
   - `wells team msg <team> <target> <message> [--from <sender>] [--json]`
   - `wells team broadcast <team> <message> [--from <sender>] [--json]`
   - `wells team handoff <team> --from <src> --to <dst> [--note <text>] [--lines <N>] [--json]`
   - `wells team promote <team> <target> [--json]`
   - `wells team revive <team> [--json]`
   - `wells team up <recipe> [--cwd <dir>] [--json]`
   - `wells history [--agent <kind>] [--team <team>] [--cwd <substr>] [--limit <N>] [--json]`
   - `wells resume <target> [--new-name <name>] [--cwd <dir>] [--json]`

## Test Plan
- **Unit tests**:
  - `TeamRecord` / `TeamRecipe` atomic read/write and validation.
  - Team hierarchy tree construction (lead, nested workers, exited members).
  - Handoff payload synthesis and history filtering/sorting.
- **Integration tests**:
  - End-to-end `TestSandbox`: `team create` -> `team spawn` heterogeneous mock agents -> `team status` -> `team msg` -> `team handoff` -> `team promote` -> stop/exit sessions -> `wells history` -> `wells resume` & `wells team revive` verifying native hash resume invocation and preserved team roles.
  - `--worktree` spawn inside a temporary git repo creates an isolated worktree and records `worktree_path`.

## Definition of Done
- [x] Team store, mailbox, recipes, history, resume, revive, and worktree isolation implemented cleanly.
- [x] Unit and integration tests pass via `./scripts/verify.sh`.
