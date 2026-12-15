# F28 — 分頁與窗格管理

- **Status**: `done`
- **Dependencies**: F27

## Definition of Done

- [x] 分頁重新命名、拖移、固定、暫存及跨空間移動，沿用焦點目錄
- [x] 窗格交換、縮放、調整比例與方向導航後可還原，關閉與終止有明確區別
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## Verification Summary

- Reviewed `ADR-0013` and `ADR-0017` before implementation; extended `WorkspaceTab` (`pinned`, `zoomed_pane`) and `WorkspaceLayout` (`parked_tabs`, pure tree/tab operations) with 100% backwards-compatible `#[serde(default)]` v4 `layout.json` loading.
- Added unit tests in `crates/wells-app/src/layout.rs`, `crates/wells-app/src/keymap.rs`, and `crates/wells-app/src/ui/team_workspace.rs` covering tab rename, pin/unpin ordering & close guard, drag/index reorder boundary enforcement, park/unpark & last-tab guard, cross-space tab move invariants, pane zoom/unzoom & auto-clear, 4-direction geometric pane swap, equalize splits, keyboard split resize clamping, keymap resolution, and JSON round-trip.
- Added GPUI interactive regression test `gui_regression_tabs_rename_pin_park_move_and_pane_zoom_swap_equalize` in `crates/wells-app/src/ui/gui_regression.rs` verifying pane zoom (`⌘⇧Enter`) + `ZOOMED` badge click restore with preserved ratio, pane swap (`⌃⌥←`), resize (`⌘⌥]`), equalize splits, double-click tab rename modal with strict PTY input isolation, pin close protection, park/restore via `Parked (N)` pill & Go-To palette, and cross-space tab move.
- Added `TestSandbox` integration test `park_and_move_tab_keeps_daemon_sessions_alive_while_kill_terminates_pty` in `crates/wells-app/tests/app_daemon_sync.rs` verifying parking/unparking/cross-space moving/closing (detach) keeps daemon PTY sessions alive & interactive while explicit `Kill` terminates the PTY process with zero orphan leaks.
- Ran `./scripts/verify.sh` (all 6 gates passed, 98 `wells-app` unit/GPUI tests + 14 `app_daemon_sync` integration tests + all workspace tests green), `./scripts/gui-visual.sh headless` (8/8 + 1/1 passed), and `RUSTFLAGS="-D warnings" cargo clippy -p wells-app --features gui-visual --all-targets -- -D warnings` (0 warnings).
