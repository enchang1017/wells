# F18 — Enhanced `Needs You` Queue, Quick Reply & Stuck Detection

- **Phase**: Phase 4 (Agent-Native & Teams)
- **Status**: `todo`
- **Dependencies**: F15, F16
- **Crates**: `crates/wells-protocol`, `crates/wells-core`, `crates/wells-cli`
- **ADR**: [ADR-0011](../docs/adr/ADR-0011-cross-agent-teams-skills-and-needs-you.md)

## Goal
Elevate human-in-the-loop supervision with a structured `Needs You` queue, one-step `Quick Reply` (sending input and automatically clearing the blocked/attention state), and a conservative silent-stuck detector that catches agents waiting on an unhooked interactive prompt.

## Scope & Spec
1. **Protocol & Schema (`wells-protocol`)**:
   - Add `AttentionInfo { reason: Option<String>, choices: Vec<String>, since_ms: u64, inferred: bool }` on `AgentStatus` (`#[serde(default, skip_serializing_if = "Option::is_none")]`).
   - Extend `SessionReportParams` with optional `choices: Vec<String>` so hooks/agents can advertise quick choices (e.g., `["y", "n"]`).
   - Add `session.quick_reply` RPC (`target`, `text`, `no_enter`) + `SessionQuickReplyParams` / `SessionQuickReplyResult`, registered in OpenRPC schema.
2. **Stuck / Silent-Prompt Detector (`wells-core::stuck`)**:
   - Pure detection logic checking: `ProcessState::Running` + `AgentState::Working` + idle output duration >= threshold (`WELLS_STUCK_SECS`, default 90s; `0` disables) + trailing screen lines match explicit interactive prompt patterns (`[y/N]`, `[Y/n]`, `(yes/no)`, `Approve`, `Allow`, `Press Enter`, `Continue?`, etc.).
   - Daemon background sweep transitions matching sessions to `AgentState::Blocked` with `attention.inferred = true` and emits standard `SessionStatusChanged` (triggering macOS notification).
   - Receiving new PTY output or `session.quick_reply` clears inferred attention cleanly.
3. **CLI (`wells-cli`)**:
   - `wells attention [--team <team>] [--json]` — prioritized list of all sessions needing human action (sorted oldest-waiting first, showing agent badge, team, role, wait duration, reason, suggested choices).
   - `wells reply <target> <text> [--no-enter] [--json]` — calls `session.quick_reply`.
   - Extend `wells report` with `--choice <OPT>` (repeatable).

## Test Plan
- **Unit tests**:
  - `AttentionInfo` serde compatibility and sorting rules.
  - Stuck detector matrix: normal build/compile output (no false positives), sleeping process with no prompt (no false positives), interactive approval prompts (`[y/N]`, `Approve tool?`, `Press Enter`) exceeding threshold (detected), threshold=0 disabled.
- **Integration tests**:
  - Real `TestSandbox` daemon: agent reports `needs_you` with `--choice y --choice n` -> `wells attention --json` lists it with team/role/choices -> `wells reply <target> y` writes to PTY and transitions state back to `working` with `attention = None`.
  - Short `WELLS_STUCK_SECS=1` test with a mock prompt script: daemon infers `Needs You` (`inferred: true`), then `wells reply` resolves it.

## Definition of Done
- [ ] `AttentionInfo`, `session.quick_reply`, stuck detector, `wells attention`, and `wells reply` implemented.
- [ ] Unit and integration tests pass via `./scripts/verify.sh`.
