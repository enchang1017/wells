# F02 — macOS Background Daemon & Unix Socket Server

- **Phase**: Phase 1 (MVP)
- **Status**: `pending`
- **Dependencies**: F00, F01
- **Crates**: `crates/wells-core`, `crates/wells-cli`

## Goal
Implement the persistent background daemon lifecycle and concurrent Unix Domain Socket JSON-RPC server on macOS, plus `wells server start | stop | status`.

## Scope & Spec
1. **Socket & State Paths (macOS)**:
   - Default socket: `/tmp/wells-<uid>/daemon.sock` (dir permissions `0700`, verified `< 104` bytes).
   - Overridable via `WELLS_SOCKET` and `WELLS_STATE_DIR`.
   - PID file alongside socket (`daemon.pid`).
2. **Safe Detached Start on macOS**:
   - `wells server start` spawns `wells server run --daemonized` detached (`process_group(0)` / `setsid`), redirecting stdio to log file, and waits until `server.ping` succeeds (with timeout).
   - `--foreground` mode for debugging and `launchd`.
   - Auto-start helper for other CLI commands when daemon isn't running (`--no-autostart` opt-out).
3. **Stale Socket & Single-Instance Safety**:
   - Detect live daemon via connect + `server.ping` (idempotent `server start`).
   - If socket file exists but connection fails and PID is dead, clean up stale socket before binding.
4. **Concurrent JSON-RPC Server**:
   - `tokio::net::UnixListener` handling multiple concurrent client connections cleanly.
   - Implements `server.ping`, `server.status` (version, pid, uptime, session_count, socket_path), and `server.shutdown` (graceful teardown + socket unlink).

## Test Plan
- **Unit tests**:
  - Path resolution & 104-byte macOS socket path validation.
  - Stale socket detection logic.
- **Integration tests (`wells-test-harness`)**:
  - `server start` -> `server status` -> `server ping` -> `server stop` cleans up socket & PID file.
  - Calling `server start` twice is idempotent and returns same daemon PID.
  - Recovery from a leftover stale socket file.
  - 20 concurrent RPC clients calling `server.ping` / `server.status` simultaneously without error.
  - Zero leaked daemon processes after `TestSandbox` drop.

## Definition of Done
- [ ] `wells server start|stop|status` and `--foreground` work end-to-end on macOS.
- [ ] All unit & integration tests pass via `./scripts/verify.sh`.
