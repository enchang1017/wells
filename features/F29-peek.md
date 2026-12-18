# F29 — 背景工作預覽與收納

- **Status**: `removed`（2026-12-18，見 [ADR-0028](../docs/adr/ADR-0028-close-terminates-sessions.md)；終端內 address 跳轉保留，未掛載時改開新分頁）
- **Dependencies**: F27

## Definition of Done

- [x] 無窗格的工作可預覽、固定、停放、移入分頁或分割
- [x] 從終端內地址跳轉，關閉預覽不終止程序或搶走輸入
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## Implementation Summary

- **ADR Review**: Reviewed `ADR-0014`, `ADR-0015`, `ADR-0017`, `ADR-0018`, `ADR-0019`.
- **Pure State & Classification (`crates/wells-app/src/peek.rs`)**:
  - `collect_background_jobs` classifies unpaned and explicitly parked daemon sessions sorted by attention urgency and recency.
  - `PeekState` state machine handles read-only preview snapshots, error/reconciliation branches, pin/unpin persistence across outside clicks, and unpinned auto-dismissal.
  - `parse_session_address_token` and `resolve_address_target` resolve `t<n>`, `local:t<n>`, and `<machine>:t<n>` tokens against live sessions (focusing mounted panes or opening Peek for unpaned jobs; rejecting false positives such as `test1`, `utf8`, `t0`, `0xt1`, `a_t1`, `http://host/t1`).
- **Layout Persistence (`crates/wells-app/src/layout.rs`)**:
  - Added backwards-compatible `#[serde(default)] parked_session_ids` plus `park_session`, `unpark_session`, `mounted_session_ids`, `promote_session_to_tab`, and `promote_session_to_split`.
- **Read-Only Backend Preview (`crates/wells-app/src/backend.rs`)**:
  - Added read-only `BackendCommand::ReadPeek` (`session.read`) and `BackendEvent::PeekLoaded` / `PeekFailed` without resizing, sending input to, or terminating background PTYs.
- **In-Terminal Address Links & Action Registry (`crates/wells-app/src/terminal.rs`, `crates/wells-app/src/keymap.rs`)**:
  - Extended `LinkKind` with `SessionAddress` and wired `⌘+Click` jumps in `WellsAppView`.
  - Registered `TogglePeek` (`panel.peek`, default `⌘⇧K`) and `ParkSession` (`session.park`) in `ActionRegistry` with zero default keymap conflicts (keeping bare `⌘F` unbound).
- **Non-Intrusive Peek Drawer & Sidebar Tray (`crates/wells-app/src/ui/peek.rs`, `crates/wells-app/src/ui.rs`, `crates/wells-app/src/ui/team_workspace.rs`)**:
  - Added floating read-only `peek-panel` (`peek-pin`, `peek-park`, `peek-to-split`, `peek-to-tab`, `peek-close`, `peek-output`) with `.occlude()` and wheel scroll isolation, `ws-bg-jobs-btn` tab-bar chip, and `sidebar-bg-section` tray.
  - Opening/pinning/closing Peek never emits `BackendCommand::Kill` and never steals keyboard input from the focused main terminal pane.

## Verification Results

- `cargo fmt --all -- --check`: passed
- `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets -- -D warnings`: passed (0 warnings)
- `RUSTFLAGS="-D warnings" cargo clippy -p wells-app --features gui-visual --all-targets -- -D warnings`: passed (0 warnings)
- `./scripts/gui-visual.sh headless`: passed (`19/19` `gui_regression` tests + `1/1` modal test, including 3 new F29 GPUI regression tests verifying peek/pin/close input preservation & zero `Kill`, promote to split/tab & park persistence, `⌘+Click` address jump, and non-overlapping bounds at `1280x820` & `720x520`)
- `./scripts/verify.sh`: passed (`466` workspace unit tests including `150` in `wells-app` + `106` workspace integration tests including `19` in `wells-app/tests/app_daemon_sync.rs` with new F29 `TestSandbox` live-daemon test verifying read-only preview and `ProcessState::Running` preservation; `0` `/tmp/w-*` leaks)
