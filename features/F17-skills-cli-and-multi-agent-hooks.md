# F17 — Agent-Native `wells skill` CLI & Multi-Agent Hooks

- **Phase**: Phase 4 (Agent-Native & Teams)
- **Status**: `done`
- **Dependencies**: F15, F16
- **Crates**: `crates/wells-cli`
- **ADR**: [ADR-0011](../docs/adr/ADR-0011-cross-agent-teams-skills-and-needs-you.md)

## Goal
Ship a built-in, battle-tested Agent Skill (`SKILL.md`) and `wells skill` installer CLI so any coding agent (`agy`, Claude Code, Codex, Gemini, Cursor, OpenCode) immediately knows how to lead or participate in a cross-agent `wells` team, plus expand `wells hooks` beyond Claude Code to multi-agent presets with automatic session-hash reporting.

## Scope & Spec
1. **Embedded Cross-Agent Orchestration `SKILL.md`**:
   - Embedded via `include_str!` in `crates/wells-cli/assets/SKILL.md`.
   - Teaches agents: acting as Team Lead (`wells team create/spawn/status/msg/handoff/revive`), non-polling blocking waits (`wells wait`), human escalation (`wells report --state needs_you`), session-hash hygiene, and cleanup.
2. **`wells skill` CLI**:
   - `wells skill print` — prints the full `SKILL.md` to stdout.
   - `wells skill install [--target agents|claude|codex|agy|all] [--dir <path>] [--dry-run] [--json]` — atomically writes `<target>/wells/SKILL.md` (with safe overwrite/status reporting).
   - `wells skill status [--target ...] [--dir <path>] [--json]` — checks installed locations and whether they match the current binary's embedded skill version.
3. **Multi-Agent Hook Presets (`wells hooks`)**:
   - Expand `AgentPreset` to support `claude`, `codex`, `gemini`, `opencode`, `cursor`, `agy`.
   - Enhance Claude hook command to extract `session_id` from hook stdin JSON (when present) and forward `--session-hash` to `wells report`.
   - Provide safe JSON merge/install for settings-based presets (`claude`, `gemini`, `agy`) and print-ready hook/wrapper configs for CLI-based presets (`codex`, `opencode`, `cursor`).

## Test Plan
- **Unit tests**:
  - Embedded `SKILL.md` frontmatter and required command references validation.
  - Skill target directory resolution, atomic install, idempotent re-install, outdated detection, and dry-run behavior.
  - All 6 `AgentPreset` hook generators, Claude `session_id` forwarding helper, and JSON merge preservation.
- **Integration tests**:
  - `wells skill print`, `wells skill install --dir <sandbox>`, `wells skill status --json`.
  - `wells hooks print` and `wells hooks install --settings-path <tmp>` across supported presets.

## Definition of Done
- [x] Embedded `SKILL.md`, `wells skill` subcommands, and multi-agent `wells hooks` presets implemented.
- [x] Unit and integration tests pass via `./scripts/verify.sh`.
