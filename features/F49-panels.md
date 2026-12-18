# F49 — 內建面板與通知收件匣

- **Status**: `done`
- **Dependencies**: F48
- **ADR**: [ADR-0036](../docs/adr/ADR-0036-builtin-panels-and-notification-inbox.md)

## Definition of Done

- [x] 提供空間樹、Agent 清單、Git 變更、工作輸出與可定位通知面板
- [x] 測試大型倉庫、空目錄、無效目標、已讀與面板生命週期
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## 驗收結果 (2026-12-19)

- **ADR**：已審查 `ADR-0019`（動作註冊表）、`ADR-0029`～`ADR-0035`（Space 範圍、共享／本地版面分離、桌面控制端點、Skill 文件防漂移、遠端 Space 與機器範圍鍵、版面停駐區、擴充面板），建立 `docs/adr/ADR-0036-builtin-panels-and-notification-inbox.md` 並加入索引。
- **實作**：
  - `wells-app::panels`（無 GPUI 依賴）：空間樹、Agent 清單排序與篩選、`git status --porcelain=v1 -z` 載入器（5 秒期限、500 檔上限、8 MiB 輸出上限）、輸出尾端（200 行、每行 400 字）、通知收件匣模型（未讀合併、200 筆上限）、`<state>/inbox.json` 原子寫入與背景寫入執行緒、損毀檔改名 `.corrupt`、通知目標定位。
  - 版面：新增內建面板 `spaces`、`agents`、`git`、`output`、`inbox`（不可移除）；`Review` 右側為 Inspector→Git→Inbox、底部為 Quick Reply→Output；`LayoutProfiles::show_dock`。
  - App：`ui/dock_stack.rs` 依版面順序堆疊繪製所有面板（內建、F49、已批准擴充；擴充面板不再另起一欄），F49 面板標題列可收合；`ui/panel_views.rs`（空間樹、Agent 清單）、`ui/work_panels.rs`（背景 git、`BackendCommand::ReadOutput` 讀取輸出、點擊檔案複製絕對路徑）、`ui/inbox_ui.rs`（注意力提醒、輸入未送出、警告、斷線、錯誤狀態列；點擊定位與「no longer available」）、`ui/builtin_panels.rs`（`panel.focus` 與每幀排程）。
  - 動作：`panel.focus {panel}`、`inbox.mark_all_read`、`inbox.clear`、`inbox.open_latest`；`wells desktop state` 新增 `inbox_unread`／`inbox      N unread`。
  - 文件：`crates/wells-cli/assets/SKILL.md` 新增面板與收件匣指令；`docs/herdr-migration.md` 的 `herdr-app inbox toast` 仍為 unsupported（只說明 App 收件匣），摘要計數不變。
- **Unit Tests**：`wells-app::panels::tests` 12 項全部通過：`space_tree_lists_spaces_tabs_panes_and_remote_machine_state`、`agent_rows_sort_by_phase_unread_and_recency_and_filter`、`porcelain_parsing_handles_branch_renames_untracked_and_caps`、`huge_porcelain_output_keeps_only_the_cap`、`git_loader_reports_missing_not_repo_timeout_failure_and_byte_cap`、`output_tail_is_bounded_and_clips_long_lines`、`output_target_follows_focus_or_pin_and_reports_gone_sessions`、`inbox_dedupes_unread_entries_orders_newest_first_and_tracks_read_state`、`inbox_cap_evicts_oldest_read_entries_first`、`inbox_persistence_round_trips_and_recovers_from_bad_files`、`locating_targets_reports_entries_that_are_no_longer_available`、`panel_lifecycle_register_show_hide_unregister_and_reregister`；`layout_profiles::tests` 更新 Review 版面與已知面板清單。
- **GPUI headless**（`crates/wells-app/src/ui/panel_tests.rs`）6 項通過：`review_layout_stacks_builtin_and_new_panels_in_dock_order`、`space_tree_clicks_select_spaces_tabs_and_panes`、`agent_rows_jump_to_mounted_agents_and_pin_output`、`inbox_entries_locate_sources_update_badge_and_survive_restart`、`mark_all_read_updates_badge_and_actions_report_errors`、`panel_lifecycle_follows_layout_toggles_and_git_handles_empty_dirs`；既有 `layout_tests`（5）、`extension_tests`（2）與 `gui_regression` 在新的堆疊繪製下全部通過。
- **TestSandbox 跨程序**（`crates/wells-cli/tests/panels_cli.rs`）4 項通過（0.9s）：
  - `git_changes_cap_a_large_repo_off_the_calling_thread`：真實 git 倉庫 3000 檔（1500 修改、1 重新命名、1 未追蹤），背景載入期間呼叫端持續輪詢、結果只列 500 檔並回報其餘 1002 檔、重新命名原路徑正確、1 ms 期限回報逾時且在 2 秒內返回。
  - `git_changes_handle_empty_missing_and_clean_folders`：空目錄為非倉庫、不存在的目錄、乾淨倉庫（分支 `trunk`、0 變更）。
  - `exited_session_keeps_its_output_tail_then_becomes_unavailable`：真實 daemon 中輸出 300 行後結束的 session，輸出目標為「已結束」、尾端以 `line-299` 結尾且不超過 200 行；`wells rm job` 後收件匣目標與輸出目標皆為「no longer available」，daemon 停止後無殘留程序。
  - `inbox_read_state_survives_a_restart_and_is_driven_by_the_cli`：透過真實 `wells desktop state`／`run inbox.mark_all_read`／`run inbox.clear` 與桌面控制伺服器操作，缺少參數的 `panel.focus` 回 `InvalidActionParams`，重新啟動後未讀數維持 0、檔案內兩筆皆為已讀。
- **手動（隔離環境）**：以 scratch 目錄的 `HOME`、`WELLS_STATE_DIR`、`WELLS_LOG_DIR`、`WELLS_SOCKET` 啟動 debug 版 `wells-app`：`wells desktop run layout.switch --param name=Review`、`panel.focus --param panel=spaces`（自動建立「Review Copy」）、`panel.focus --param panel=agents` 成功；兩個以 `wells report --state needs_you` 回報的 session 讓 `wells desktop state` 顯示 `inbox      2 unread`，`inbox.open_latest` 聚焦到 `asker2`（未讀變 1）；`wells rm --force asker` 後再次 `inbox.open_latest` 回「Session 951ee7fd is no longer available」（結束碼 1）；新增一筆未讀後結束並重新啟動 App，`inbox      1 unread` 保留，`inbox.mark_all_read` 後為 0；`wells desktop actions` 列出 `panel.focus`、`inbox.*`。截圖因終端機沒有螢幕錄製權限無法擷取，面板外觀由 GPUI headless 測試覆蓋。
- **品質門檻（`./scripts/verify.sh`）**：Shell 語法檢查、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、741 項 unit／bin 測試與 166 項整合測試（0 failed）、`/tmp/w-*` 殘留檢查全數通過。
