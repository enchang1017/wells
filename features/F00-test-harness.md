# F00 — Testing & Verification Harness (Gatekeeper)

- **Phase**: Gate (Must be completed before `F01+`)
- **Status**: `done`
- **Dependencies**: None
- **Crate / Paths**: `crates/wells-test-harness/`, `scripts/verify.sh`, `tests/`

## Goal
Build a deterministic, fast, leak-free testing harness tailored for macOS PTYs, Unix Domain Sockets, async daemons, OSC 7501 streams, and CLI end-to-end flows so every feature lands with thorough automated tests from day one.

## Scope & Components
1. **`TestSandbox`**:
   - Creates a short-path temp directory under `/tmp/` (respecting macOS's 104-byte Unix socket `sun_path` limit).
   - Provides isolated `socket_path()`, `log_dir()`, `state_dir()`, and preconfigured env map (`WELLS_SOCKET`, `WELLS_STATE_DIR`, `WELLS_DISABLE_NOTIFICATIONS=1`).
   - Cleans up sockets, tracked processes, and temp files automatically on `Drop`.
2. **Process & Orphan Leak Guard (`ProcessGuard`)**:
   - Tracks spawned child PIDs / process groups.
   - Sends `SIGTERM` -> `SIGKILL` to process groups on teardown and asserts zero leaked children via `kill(pid, 0)`.
3. **Deterministic Mock Agent Fixtures (`MockAgent`)**:
   - Helper to generate executable mock agent scripts inside the sandbox:
     - `osc_emitter`: emits arbitrary OSC 7501 transitions (`working` -> `blocked` -> `done` / `error`), supports split-chunk writes and `ST`/`BEL` terminators.
     - `probe_responder`: emits `\x1b]7501;?\x1b\\` and verifies host ACK reply.
     - `interactive_echo`: reads lines from stdin, echoes structured markers, changes OSC 7501 state on input.
     - `sigterm_stubborn`: traps `SIGTERM` so `killpg` -> `SIGKILL` escalation can be tested.
     - `no_tty_hook`: invokes `wells report` without a controlling TTY.
4. **Real macOS PTY Test Driver (`PtyTestDriver`)**:
   - Spawns commands (including `wells attach`) inside a real macOS PTY via `portable-pty`.
   - Supports `write_bytes`, `write_line`, `send_ctrl_backslash` (`0x1C`), `resize(cols, rows)`, and timeout-bounded `wait_for_output(substring, timeout)`.
5. **Async Unix Socket / NDJSON Test Client (`RawSocketClient`)**:
   - Connects to Unix sockets with retry/backoff (`wait_for_socket`).
   - Sends/receives NDJSON JSON-RPC messages with strict timeouts so tests never hang indefinitely.
6. **Unified Verification Runner (`scripts/verify.sh`)**:
   - Runs `cargo fmt --all -- --check`
   - Runs `cargo clippy --workspace --all-targets -- -D warnings`
   - Runs `cargo test --workspace -- --nocapture` (or summary mode)
   - Checks that no stray `wells` test processes remain running.

## Test Plan (Harness Self-Tests)
- `sandbox_socket_path_respects_macos_104_byte_limit`
- `sandbox_cleans_up_files_and_processes_on_drop`
- `process_guard_kills_stubborn_process_group_with_no_orphans`
- `pty_driver_runs_interactive_mock_agent_and_handles_resize`
- `osc_mock_agent_emits_valid_st_and_bel_sequences`
- `raw_socket_client_roundtrip_and_timeout_enforcement`

## Definition of Done
- [x] `wells-test-harness` compiles cleanly on macOS arm64 with zero warnings.
- [x] All harness self-tests pass via `./scripts/verify.sh`.
- [x] No orphan child processes or leftover `/tmp/wells-test-*` directories after test runs.
