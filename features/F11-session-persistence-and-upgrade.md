# F11 — Session Metadata Persistence & Safe Upgrade

- **Phase**: Phase 2 (macOS Polish)
- **Status**: `in_progress`
- **Dependencies**: F03, F06
- **Crates**: `crates/wells-core`, `crates/wells-cli`

## Goal
Persist session metadata and audit events cleanly to disk, and define a clear version handshake and safe daemon upgrade path.

## Scope & Spec
1. **Metadata & Event Log Persistence**:
   - Store session metadata snapshots (command, cwd, timestamps, final exit code, status history) in state dir so exited sessions and audit logs survive queries.
   - `wells logs <TARGET>` prints chronological status transitions & lifecycle events.
2. **Protocol Version Handshake**:
   - `server.status` reports `protocol_version` and `binary_version`.
   - CLI warns clearly when CLI and running daemon versions diverge.

## Test Plan
- **Unit tests**:
  - Atomic JSON state file read/write and version mismatch detection.
- **Integration tests**:
  - Persist session audit trail, verify `wells logs` output, verify version mismatch warning formatting.

## Definition of Done
- [x] Persistence & version handshake tests pass via `./scripts/verify.sh`.
