# F89 — 遠端分頁關閉與失效 session 綁定修正

- **Status**: `in_progress`
- **Dependencies**: F44（遠端 Space）、F60（關閉分頁與側邊欄隱藏）
- **ADR**: 不新增；沿用 [ADR-0033](../docs/adr/ADR-0033-remote-spaces-and-reattach.md) 的 `(machine, session)` 規則，不改協定、版面格式或 crate 邊界。

## 目標

遠端 Space 的已退出 session 按 × 後不再出現；遠端 session 被刪除後，不留下失效綁定或過時的 attach 錯誤。

## 範圍

- 遠端隱藏紀錄以 `<alias>:<id>` 存入既有的 `dismissed_sidebar_sessions`，各機器的快照只清理自己的紀錄。
- 遠端側邊欄隱藏「已關閉、已退出、沒有 pane 引用」的 session；仍在執行的一律顯示。
- attach 回覆 `-32001` 時，比照 `SessionRemoved` 處理遠端綁定；已不需要該 session 的 pane 忽略遲到的失敗。
- 遠端快照清除綁定後立即存檔。

## 不在範圍內

- 從遠端 daemon 刪除已退出的 session（`wells rm`）。
- 本機 session 的 attach 失敗處理與最後一個分頁的關閉行為。

## 驗收條件

1. 關閉執行中的遠端分頁，只終止該遠端 session。
2. 已退出的遠端分頁關閉後，後續快照不會讓它再出現；明確重新開啟才恢復。
3. 被刪除的遠端 session 不留下綁定，也不反覆顯示 attach not found。
4. 本機與其他機器的同 ID session、執行中 agent、釘選分頁、最後一個分頁維持原有保護。

## 測試策略（AGENTS.md §3）

- **Unit**：`layout_scope.rs` 的各機器隱藏紀錄清理。
- **GUI（GPUI headless）**：`ui/remote_tab_close_tests.rs`，實際點擊分頁 × 並檢查側邊欄。
- **Integration**：`tests/app_daemon_sync.rs`，真實沙盒 daemon 對已刪除 session 回報 `session_missing`。

## Definition of Done

- [x] 先有失敗的回歸測試，再修正
- [x] `pre-commit` 全數通過
- [ ] 在 MacBook 連線 Mac mini 的真實 GUI 驗收
