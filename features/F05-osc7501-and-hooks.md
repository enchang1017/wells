# F05 — OSC 7501 Program Status Protocol & Hook Bridge

- **Phase**: Phase 1 (MVP)
- **Status**: `pending`
- **Dependencies**: F04
- **Crates**: `crates/wells-core`, `crates/wells-cli`

## Goal
Implement native Program Status Protocol (**OSC 7501**) parsing directly in the PTY stream plus an out-of-band CLI reporting bridge (`wells report`) for detached agent hooks that run without a controlling TTY.

## Scope & Spec
1. **Chunk-Safe OSC 7501 Stream Scanner**:
   - Stateful byte scanner processing PTY output before/alongside VT100 ingestion.
   - Recognizes both terminators:
     - ST: `\x1b]7501;<payload>\x1b\\`
     - BEL: `\x1b]7501;<payload>\x07`
   - Never breaks multi-byte UTF-8 or non-7501 OSC/CSI sequences; survives escape sequences arbitrarily split across 1-byte or N-byte `read()` chunks.
   - Enforces a safety max payload length (e.g. 4 KB) so malformed unclosed OSC sequences cannot exhaust memory.
2. **Payload & Probe Semantics**:
   - Key-value pairs separated by `:` or `;` (e.g., `state=blocked:app=claude:message=Approve rm?`).
   - Supported `state` values: `idle`, `working`, `blocked` (alias `needs_you`), `done`, `error`.
   - Capability query `\x1b]7501;?\x1b\\` (or BEL): daemon automatically writes an OSC 7501 capability ACK back to the PTY stdin so supporting agents (e.g., Claude Code) detect host support.
3. **Detached Hook Bridge (`session.report` / `wells report`)**:
   - `wells report [--target NAME|ID] --state <STATE> [--app APP] [--message MSG]`
   - If `--target` is omitted, reads `WELLS_SESSION_ID` from environment.
   - Updates session status identically to OSC 7501 and emits the same state-change events.

## Test Plan
- **Unit tests**:
  - Byte-by-byte chunk-split feeding of OSC 7501 (`ST` and `BEL` terminators).
  - Interleaved normal text, UTF-8 (Traditional Chinese / emoji), CSI color codes, and other OSC codes (e.g., OSC 0 window title) pass through intact.
  - Malformed / oversized / unclosed OSC 7501 sequences fail gracefully without hanging or leaking memory.
  - Probe query (`7501;?`) triggers probe callback.
- **Integration tests (`wells-test-harness`)**:
  - `osc_emitter` mock agent transitions `working` -> `blocked` -> `done`; verify `wells ls --json` reflects exact `state`, `app`, `message`.
  - `probe_responder` mock agent sends `7501;?` and asserts daemon replies with ACK.
  - `no_tty_hook` spawns detached without a TTY (`setsid` / `/dev/null`), runs `wells report --state blocked --app claude`, and updates parent session status.

## Definition of Done
- [ ] Streaming OSC 7501 parser + probe ACK + `wells report` implemented.
- [ ] Full byte-split & edge-case unit tests + integration tests pass via `./scripts/verify.sh`.
