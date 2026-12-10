# F09 — macOS `launchd` Integration & Log Management

- **Phase**: Phase 2 (macOS Polish)
- **Status**: `in_progress`
- **Dependencies**: F02
- **Crates**: `crates/wells-core`, `crates/wells-cli`

## Goal
Provide first-class macOS LaunchAgent management so `wells-core` starts reliably at login and maintains bounded logs in standard macOS directories.

## Scope & Spec
1. **LaunchAgent Management**:
   - `wells server install-launchd [--plist-path ...]` generates `~/Library/LaunchAgents/dev.wells.daemon.plist` pointing to `wells server run --foreground`, with `KeepAlive` and `RunAtLoad`, and loads it via `launchctl bootstrap`.
   - `wells server uninstall-launchd` boots out and removes the plist cleanly.
2. **macOS Log Directory & Rotation**:
   - Default log directory: `~/Library/Logs/wells/daemon.log`.
   - Size-based log rotation (e.g., 10 MB, keep 3 rotated files) so long-running daemons never fill disk.

## Test Plan
- **Unit tests**:
  - Plist XML generation & validation (paths, arguments, env vars, XML escaping).
  - Log rotation behavior under size threshold in `TestSandbox`.
- **Integration tests**:
  - `install-launchd --dry-run` / custom plist output verification via `plutil -lint` on macOS.

## Definition of Done
- [ ] Validated macOS plist generation (`plutil -lint` passes) and bounded log rotation tested via `./scripts/verify.sh`.
