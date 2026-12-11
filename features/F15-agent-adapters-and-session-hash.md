# F15 — Agent Adapter Registry, Identity & Session Hash Persistence

- **Phase**: Phase 4 (Agent-Native & Teams)
- **Status**: `todo`
- **Dependencies**: F11
- **Crates**: `crates/wells-protocol`, `crates/wells-core`, `crates/wells-cli`
- **ADR**: [ADR-0010](../docs/adr/ADR-0010-agent-adapter-registry-and-session-hash.md)

## Goal
Give every `wells` session first-class cross-vendor agent identity (`agy`, `claude`, `codex`, `grok`, `gemini`, `cursor`, `opencode`, `shell`, `custom`), team/hierarchy metadata (`team_id`, `team_name`, `role: lead|worker|solo`, `parent_session_id`), and durable native **Session Hash** capture + resume command synthesis so any session can be instantly revived with its original conversation context.

## Scope & Spec
1. **Protocol & Schema Extensions (`wells-protocol`)**:
   - Add `AgentKind`, `TeamRole`, `SessionMeta`, `SessionUpdateMetaParams`, `SessionUpdateMetaResult`, and `DaemonEvent::SessionMetaUpdated`.
   - Embed `#[serde(default)] pub meta: SessionMeta` in `SessionInfo` (fully backwards-compatible with older payloads).
   - Extend `SessionSpawnParams` and `SessionReportParams` with optional agent/team/hash fields.
   - Add `session.update_meta` JSON-RPC method and register it in the OpenRPC 1.3.2 schema.
2. **Agent Adapter Registry (`wells-core::adapters`)**:
   - Built-in adapters for `agy`, `claude`, `codex`, `grok`, `gemini`, `cursor`, `opencode`, `shell` with display name, icon glyph, icon key, accent color hex, binary detection, resume command builder, and stdout session-hash extractor.
   - Support optional user overrides in `~/.config/wells/agents.json`.
3. **Runtime & Persistence (`wells-core`)**:
   - Extend OSC 7501 parser to accept optional `session_hash=<id>` (`sid=<id>`) and `task=<summary>`.
   - Auto-detect `agent_kind` from command if omitted; auto-extract `agent_session_hash` from PTY output lines; inject `WELLS_TEAM_ID`, `WELLS_TEAM_ROLE`, `WELLS_PARENT_SESSION_ID`, `WELLS_AGENT_KIND` into spawned PTY env.
   - Upgrade `SessionRecord` (`schema_version = 2`, backwards-compatible with v1) to persist `meta` and `last_resume_command`.
4. **CLI (`wells-cli`)**:
   - Extend `wells run` with `--agent`, `--team`, `--role`, `--parent`, `--no-parent`, `--task`, `--session-hash` (auto-inherits `WELLS_SESSION_ID` as parent unless `--no-parent`).
   - Extend `wells report` with `--session-hash` and `--task`.
   - Add `wells session bind-hash <target> <hash>` and `wells agents ls [--json]` (list built-in + custom adapters).
   - Enhance `wells ls` and `wells logs` to display agent badge, role (`LEAD`/`WORKER`), team, and session hash.

## Test Plan
- **Unit tests**:
  - `AgentKind` / `TeamRole` / `SessionMeta` serde round-trips & v1/v2 `SessionRecord` backward compatibility.
  - Built-in adapter detection, resume command generation for all 8 kinds, custom `agents.json` override, and stdout session-hash extraction edge cases.
  - OSC 7501 `session_hash=` / `task=` parsing across chunk boundaries.
- **Integration tests**:
  - Real `TestSandbox` daemon: spawn parent + child session (auto-parent inheritance), bind/report session hash via `wells report --session-hash` and `wells session bind-hash`, verify `session.update_meta`, stop daemon, and confirm `wells logs --json` preserves full `meta`, `agent_session_hash`, and `last_resume_command`.

## Definition of Done
- [ ] All protocol, adapter, OSC 7501, persistence, and CLI changes implemented with zero warnings.
- [ ] Full unit + integration tests pass via `./scripts/verify.sh`.
- [ ] OpenRPC schema includes `session.update_meta` and updated DTO fields.
