# F07 — Interactive Raw-Mode Attach & Resize Sync

- **Phase**: Phase 1 (MVP)
- **Status**: `pending`
- **Dependencies**: F04, F06
- **Crates**: `crates/wells-core`, `crates/wells-cli`

## Goal
Allow users to seamlessly attach to any live background session (`wells attach <TARGET>`), restore the exact terminal screen, interact at full fidelity with resize sync, and detach with `Ctrl+\` without interrupting the running agent.

## Scope & Spec
1. **Attach Protocol (`session.attach`)**:
   - Client sends `session.attach { target, cols, rows }`.
   - Daemon resizes PTY/VT100 to `(cols, rows)`, sends initial formatted screen snapshot (`vt100::Screen::contents_formatted()` + cursor state), then streams live PTY output chunks as JSON-RPC notifications (`session.output`).
   - Client sends `session.input` (raw bytes) and `session.resize` updates over the same socket.
   - Multiple clients can attach to the same session concurrently (broadcast output).
2. **CLI Raw-Mode Client (`wells attach`)**:
   - Enables raw mode via `crossterm::terminal::enable_raw_mode()` with RAII drop guard (guarantees terminal restoration even on panic or error).
   - Listens for macOS `SIGWINCH` and forwards new terminal dimensions via `session.resize`.
   - Intercepts detach key (`Ctrl+\`, byte `0x1C`, configurable via `--detach-key`) to cleanly disconnect while keeping the session alive.
   - Exits cleanly if the underlying session terminates while attached.

## Test Plan
- **Unit tests**:
  - Detach key detection inside raw input chunks (including multi-byte paste buffers).
  - RAII raw-mode guard behavior.
- **Integration tests (`wells-test-harness` + `PtyTestDriver`)**:
  - Drive `wells attach` inside a real macOS PTY:
    - Verify initial screen snapshot replays prior output produced while detached.
    - Send interactive keystrokes -> verify live round-trip echo.
    - Trigger real PTY `resize(100, 30)` -> verify child process sees updated `tput cols` / `tput lines`.
    - Send `Ctrl+\` (`0x1C`) -> verify `wells attach` exits `0` while background session remains `Running` in `wells ls`.
    - Re-attach a second time and verify continuity.

## Definition of Done
- [ ] `wells attach` works cleanly on macOS terminals (Ghostty, iTerm2, Terminal.app, real PTY harness).
- [ ] Full real-PTY attach/resize/detach/re-attach integration tests pass via `./scripts/verify.sh`.
