# F10 — Coding Agent Presets & Hook Installer

- **Phase**: Phase 2 (macOS Polish)
- **Status**: `pending`
- **Dependencies**: F05, F06
- **Crate**: `crates/wells-cli`

## Goal
Make `wells` work seamlessly out-of-the-box with popular AI coding agents (Claude Code, Codex, Cursor Agent, OpenCode) via built-in hook configuration helpers and verification commands.

## Scope & Spec
1. **Hook Setup Helpers (`wells hooks`)**:
   - `wells hooks print claude` — outputs ready-to-use Claude Code hook JSON invoking `wells report` on `PreToolUse` / `Notification` / `Stop`.
   - `wells hooks install claude [--settings-path ...]` — safely merges hooks into Claude settings JSON without clobbering existing user hooks (atomic write + backup).
   - `wells hooks test` — runs a self-check simulating an agent emitting OSC 7501 and a detached hook calling `wells report`.

## Test Plan
- **Unit tests**:
  - Idempotent JSON merge into empty settings, existing settings with other hooks, and already-installed hooks.
- **Integration tests**:
  - Run `wells hooks install claude --settings-path <sandbox>/settings.json`, verify valid JSON and round-trip hook command execution against a live daemon.

## Definition of Done
- [ ] Idempotent hook installer and end-to-end verification tests pass.
