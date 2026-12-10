# F01 — JSON-RPC 2.0 Protocol & OpenRPC Schema

- **Phase**: Phase 1 (MVP)
- **Status**: `pending`
- **Dependencies**: F00
- **Crate**: `crates/wells-protocol`

## Goal
Define the strongly-typed wire protocol shared by `wells-core`, `wells-cli`, `wells-test-harness`, and all future clients (TUI / GPUI / agents), along with machine-readable OpenRPC schema generation.

## Scope & Spec
1. **JSON-RPC 2.0 Framing (NDJSON)**:
   - `JsonRpcRequest { jsonrpc: "2.0", id, method, params }`
   - `JsonRpcResponse { jsonrpc: "2.0", id, result | error }`
   - `JsonRpcNotification { jsonrpc: "2.0", method, params }`
   - Standard JSON-RPC error codes (`-32700`..`-32603`) + domain error codes (`SessionNotFound`, `DuplicateSessionName`, `SessionAlreadyExited`, `InvalidState`, `Timeout`).
2. **Core Domain DTOs**:
   - `SessionId`, `SessionInfo`, `ProcessState`, `AgentState` (`idle`, `working`, `blocked`, `done`, `error`), `AgentStatus { state, app, message, updated_at }`.
   - Request/Response payloads for: `server.ping`, `server.status`, `server.shutdown`, `session.spawn`, `session.list`, `session.get`, `session.read`, `session.send`, `session.resize`, `session.report`, `session.wait`, `session.kill`, `session.remove`, `session.attach`, `events.subscribe`.
   - `DaemonEvent` enum (`SessionSpawned`, `SessionStatusChanged`, `SessionExited`, `SessionRemoved`).
3. **OpenRPC Schema Export**:
   - Function `openrpc_schema() -> serde_json::Value` returning valid OpenRPC 1.3 document describing all methods and error codes.
   - Exposed via `wells schema`.

## Test Plan
- **Unit tests**:
  - Round-trip serialization/deserialization for every RPC request, response, error, and notification variant.
  - Rejection of malformed JSON, wrong `jsonrpc` version, missing required fields.
  - `AgentState` alias normalization (`needs_you` -> `blocked`, case-insensitivity).
  - OpenRPC schema validation (non-empty methods list matching all defined RPC method names).

## Definition of Done
- [ ] All protocol types and NDJSON codec implemented in `wells-protocol`.
- [ ] 100% of RPC variants covered by round-trip unit tests.
- [ ] `./scripts/verify.sh` passes with zero warnings.
