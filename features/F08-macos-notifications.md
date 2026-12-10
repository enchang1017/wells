# F08 — macOS Native Attention Notifications

- **Phase**: Phase 2 (macOS Polish)
- **Status**: `pending`
- **Dependencies**: F06
- **Crate**: `crates/wells-core`

## Goal
Alert the user via macOS Notification Center whenever a background coding agent needs human attention (`blocked` or `error`, and optionally `done`), with smart throttling and test-safe disabling.

## Scope & Spec
1. **Notification Trigger Rules**:
   - Subscribes to internal `EventBus`.
   - Fires on transition into `blocked` or `error` (and `done` when enabled in config).
   - Suppressed when a client is actively attached to that session, or when `WELLS_DISABLE_NOTIFICATIONS=1` is set (always enabled in tests).
   - Per-session cooldown (e.g., 5s) to prevent notification storms.
2. **macOS Delivery**:
   - Pluggable `Notifier` trait (`MacOsNotifier` + `MockNotifier` for unit/integration tests).
   - macOS implementation delivers title (`wells: <session-name>`), subtitle (`<app> · blocked`), and body (`<message>`) cleanly without blocking the async runtime.

## Test Plan
- **Unit tests**:
  - Trigger rules: transition filtering, attached-session suppression, cooldown deduplication, `WELLS_DISABLE_NOTIFICATIONS=1` bypass.
  - Proper escaping of quotes/special characters in macOS notification payloads.
- **Integration tests**:
  - Inject `MockNotifier` in daemon tests and assert exact notification count/payload across `working` -> `blocked` -> `blocked` (cooldown) -> `done`.

## Definition of Done
- [ ] `Notifier` trait + macOS implementation + full unit & integration tests passing.
