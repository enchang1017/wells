# F27 — 專案空間與團隊分離

- **Status**: `done`
- **Dependencies**: F23, F24, F25, F26
- **ADR**: [ADR-0017](../docs/adr/ADR-0017-spaces-and-team-separation.md)

## Definition of Done

- [x] 依機器與穩定 ID 建立、切換、重新命名及排序空間
- [x] 同目錄多空間、跨隊與獨立終端能共存，舊版面可遷移
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## Verification Summary (2026-12-14)

- **Layout v4 & Space Model (`crates/wells-app/src/layout.rs`)**:
  - Defined `SpaceId`, `WorkspaceSpace`, `CloseSpaceOutcome`, and upgraded `WorkspaceLayout` to v4 (`spaces`, `active_space`, `next_space_id`) with full backwards-compatible migration from F13/F20 (v1/v2) and F21 (v3) `layout.json` into the default Space while preserving unknown `extra` fields and corrupt-file protection.
  - Unit tests (`spaces_same_cwd_and_remote_machine_use_stable_ids`, `space_rename_reorder_select_and_delete_invariants`, `v3_layout_json_migrates_seamlessly_into_v4_default_space`, plus legacy migration tests) all pass.
- **Orthogonal Space Rollups (`crates/wells-app/src/state.rs`)**:
  - Added `SpaceSummary` and `AppState::space_summaries()` aggregating distinct `Needs You` and `Working` sessions per Space while keeping Teams and Standalone sessions orthogonal.
  - Unit test `space_summaries_roll_up_status_without_conflating_teams` passes.
- **Native GPUI Spaces Switcher, Modal & Quick Go-To (`crates/wells-app/src/ui/spaces.rs`, `ui.rs`, `ui/team_workspace.rs`)**:
  - Added sidebar Spaces strip (`space-item-<idx>`, `space-new-btn`, `space-rename-btn`, `space-move-up-btn`, `space-move-down-btn`, `space-delete-btn`), Create/Rename modal (`space-modal`), and `⌘P` Go-To / `⌘⇧P` Action Palette integration for Spaces.
  - `./scripts/gui-visual.sh headless`: 7/7 `gui_regression` tests (including `gui_regression_spaces_crud_reorder_isolation_and_goto` verifying zero input leakage to hidden Space PTYs) + `workspace_modal` pass.
  - `RUSTFLAGS="-D warnings" cargo clippy -p wells-app --features gui-visual --all-targets -- -D warnings`: 0 warnings.
- **Live Daemon `TestSandbox` Integration (`crates/wells-app/tests/app_daemon_sync.rs`)**:
  - `spaces_same_folder_coexist_with_team_and_standalone_sessions_and_detach_safely`: verified two Spaces sharing the exact same folder alongside Team Lead/Worker and Standalone live PTYs, zero input leakage across Spaces, safe detach on Space deletion without killing daemon sessions, and zero sandbox leaks.
- **Full Workspace Verification**: `./scripts/verify.sh` passed 6/6 gates (shellcheck/syntax, `cargo fmt`, `cargo clippy -D warnings`, all unit tests, all integration tests, zero `/tmp/w-*` leaks).
