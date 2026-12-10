# F06 — Real-Time Event Bus & Blocking Wait Primitives

- **Phase**: Phase 1 (MVP)
- **Status**: `pending`
- **Dependencies**: F05
- **Crates**: `crates/wells-core`, `crates/wells-cli`

## Goal
Provide a real-time daemon broadcast event bus (`events.subscribe` / `wells events`) and a race-free blocking wait primitive (`session.wait` / `wells wait`) so users, scripts, agents, and future UIs react immediately without polling.

## Scope & Spec
1. **Daemon Event Bus (`tokio::sync::broadcast`)**:
   - Emits typed `DaemonEvent` notifications on:
     - `session.spawned`
     - `session.status_changed` (includes previous & new state, app, message)
     - `session.exited` (exit code / signal)
     - `session.removed`
   - Handles slow subscribers gracefully (lagged notice without blocking PTY I/O).
2. **Event Streaming (`events.subscribe` / `wells events`)**:
   - `wells events [--json] [--target NAME|ID]`
   - Streams live events as NDJSON or formatted human-readable lines until interrupted.
3. **Race-Free Blocking Wait (`session.wait` / `wells wait`)**:
   - `wells wait <TARGET> [--state blocked,done,error,exited] [--timeout SECS] [--json]`
   - Subscribes to the event bus *before* checking current session state so rapid state transitions are never missed (no TOCTOU race).
   - If the session already satisfies the condition (or has exited when `exited` is included), returns immediately.
   - Supports optional `--timeout` returning a distinct non-zero exit code on timeout.

## Test Plan
- **Unit tests**:
  - Wait condition matcher across all `AgentState` and `ProcessState::Exited` combinations.
  - Race-free check-after-subscribe semantics.
- **Integration tests (`wells-test-harness`)**:
  - `wells events --json` captures full sequence: `spawned` -> `working` -> `blocked` -> `done` -> `exited`.
  - `wells wait worker --state blocked` unblocks within <200ms when mock agent emits OSC 7501 `blocked`.
  - `wells wait` returns immediately if session is already in target state.
  - `wells wait --timeout 1` returns timeout error cleanly when state does not change.
  - End-to-end "agent-spawning-agent" orchestration test: spawn helper -> `wait --state blocked` -> `read` -> `send` approval -> `wait --state done,exited`.

## Definition of Done
- [ ] `wells events` and `wells wait` work reliably with zero polling.
- [ ] Orchestration integration tests pass via `./scripts/verify.sh`.
