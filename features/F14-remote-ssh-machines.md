# F14 — Multi-Machine SSH Aggregation (`wells machine`)

- **Phase**: Phase 3 (UI & Remote)
- **Status**: `pending`
- **Dependencies**: F02, F06
- **Crates**: `crates/wells-core`, `crates/wells-cli`

## Goal
Allow local `wells` clients and dashboards to aggregate and control `wells-core` daemons running on remote machines over SSH socket forwarding, unifying local and remote coding agents in one view.

## Scope & Spec
- `wells machine add <user@host> [--name ALIAS]`
- `wells machine ls` / `wells machine rm <ALIAS>`
- Transparent SSH Unix socket forwarding (`ssh -N -L local.sock:remote.sock`) with automatic reconnect & health monitoring.
- `wells ls` displays `machine` column; `wells attach remote:session-name` routes seamlessly.

## Test Plan
- **Unit tests**:
  - Machine target syntax parsing (`machine:session`), SSH command builder, reconnect backoff logic.
- **Integration tests**:
  - Simulated multi-daemon federation using two isolated `TestSandbox` daemons registered under distinct machine aliases.

## Definition of Done
- [ ] Multi-daemon routing and reconnect tests pass via `./scripts/verify.sh`.
