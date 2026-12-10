# F04 — Pure-Rust VT100 Screen Engine, Read & Send

- **Phase**: Phase 1 (MVP)
- **Status**: `pending`
- **Dependencies**: F03
- **Crates**: `crates/wells-core`, `crates/wells-cli`

## Goal
Feed PTY output into a pure-Rust VT100 terminal emulator with scrollback and a raw ring buffer so users and agents can cleanly `read` terminal contents and `send` input without attaching.

## Scope & Spec
1. **VT100 Screen Engine**:
   - Per-session `vt100::Parser` with configurable scrollback (default 5,000 lines) and synchronized resize (`set_size(rows, cols)`).
   - Parallel raw byte ring buffer (default 256 KB) for `--raw` inspection.
2. **Reading Output (`session.read` / `wells read`)**:
   - `wells read <TARGET> [--lines N] [--raw] [--json]`
   - Default returns clean rendered plain-text lines (stripped of ANSI cursor noise, preserving scrollback + active viewport, trailing empty screen lines trimmed cleanly).
   - `--raw` returns raw bytes from the ring buffer.
3. **Sending Input (`session.send` / `wells send`)**:
   - `wells send <TARGET> <TEXT> [--no-enter] [--keys ...]`
   - Writes text to PTY master stdin; appends `\r` unless `--no-enter` is specified.
   - Support named special keys via `--keys` (e.g. `enter`, `ctrl-c`, `ctrl-d`, `esc`, `tab`, `up`, `down`).

## Test Plan
- **Unit tests**:
  - ANSI color/cursor-movement sequences render to clean text in `read`.
  - Scrollback retention beyond viewport height (`--lines N`).
  - Raw ring buffer wrap-around behavior under high output volume.
  - Special key sequence encoding (`ctrl-c` -> `0x03`, `esc` -> `0x1b`, etc.).
- **Integration tests (`wells-test-harness`)**:
  - Spawn `interactive_echo` mock agent, `wells send` prompt, verify `wells read` captures exact response.
  - Send `ctrl-c` via `wells send --keys ctrl-c` to interrupt a sleeping process.
  - Stress test high-throughput output (e.g., 10,000 lines) and verify daemon memory stays bounded and `read --lines 20` returns the tail accurately.

## Definition of Done
- [ ] `wells read` and `wells send` work reliably with interactive processes.
- [ ] All unit & stress/integration tests pass via `./scripts/verify.sh`.
