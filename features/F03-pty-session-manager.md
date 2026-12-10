# F03 — macOS PTY & Session Lifecycle Manager

- **Phase**: Phase 1 (MVP)
- **Status**: `pending`
- **Dependencies**: F02
- **Crates**: `crates/wells-core`, `crates/wells-cli`

## Goal
Manage persistent macOS PTY sessions inside the daemon so programs and coding agents survive client disconnects, with full lifecycle tracking and clean process-group teardown.

## Scope & Spec
1. **Session Spawning (`session.spawn`)**:
   - Spawn real macOS PTY (`portable-pty`) with configurable `cols`/`rows` (default 120x36), `cwd`, custom `env`, optional human-readable unique `name`, and command/args (default user's `$SHELL`).
   - Automatically inject `WELLS_SESSION_ID`, `WELLS_SESSION_NAME`, `WELLS_SOCKET`, `TERM=xterm-256color`, `COLORTERM=truecolor`.
   - Assign short unique ID (e.g. 8-char ULID/hex prefix) and allow targeting by either `name` or `id` (or unique ID prefix).
2. **Process Monitoring & Exit Capture**:
   - Track child PID & process group ID.
   - Detect child exit asynchronously, record exit code / signal and `exited_at` timestamp, keep session record until removed (`rm`).
3. **Process-Group Cleanup (`session.kill` / `session.remove`)**:
   - `kill` sends `SIGTERM` to `-pgid` (`killpg`), waits up to grace period (configurable, default 2s), then escalates to `SIGKILL` so nested sub-processes never leak.
   - `rm` deletes an exited session (or `--force` kills then removes).
4. **CLI Commands**:
   - `wells run [--bg] [--name NAME] [--cwd DIR] [--env K=V] [-- <CMD>...]`
     - `--bg`: spawns and prints session ID/name immediately.
     - Foreground (default): spawns, streams output until exit, and exits with child's exit code.
   - `wells ls [--json]`
   - `wells kill <TARGET>` / `wells rm <TARGET> [--force]`

## Test Plan
- **Unit tests**:
  - Target resolution by exact name, exact ID, unique prefix, ambiguous prefix error, not found error.
  - Duplicate active name rejection.
- **Integration tests (`wells-test-harness`)**:
  - Spawn background command, verify `wells ls` shows running session and injected `WELLS_*` env vars.
  - Foreground `wells run -- sh -c 'exit 42'` propagates exit code `42`.
  - Background process survives CLI client exit; daemon still tracks it.
  - `wells kill` terminates a `SIGTERM`-ignoring stubborn process tree via `SIGKILL` escalation with zero orphan children left behind.
  - `wells rm` refuses running session without `--force`, succeeds after exit or with `--force`.

## Definition of Done
- [ ] Full session lifecycle works over Unix socket & CLI.
- [ ] Leak guard verifies zero orphaned processes after kill/shutdown.
- [ ] `./scripts/verify.sh` passes.
