# F81 — Revive 接續原本的 Claude 對話

- **Status**: `done`
- **Dependencies**: F75（團隊復原修正）
- **ADR**: [ADR-0058](../docs/adr/ADR-0058-claude-session-id-from-statusline.md)

## 目標

Revive Team 帶回的 Claude 成員以 `claude --resume <id>` 接續原本的對話，而不是開出空白對話。

## 範圍

- `wells quota statusline`：從 stdin 取出 `session_id`，去重後以 `session.update_meta` 綁定到 `WELLS_SESSION_ID`。
- `wells_core::resume_recovery`：沒有 hash 的舊成員從 Claude transcript 明確配對補回。
- `team_revive::recover_missing_hashes` 由 App、CLI、TUI 的 Revive Team 共用；摘要列出開新對話的成員。
- 不含：單一 session 還原的 transcript 補救、Codex 的新 ID 通道。

## Definition of Done

- [x] 單元測試：`quota::tests_session_bind`（stdin 解析與驗證、標記路徑安全、去重與最新 ID 覆寫、損壞標記）；`resume_recovery::tests`（重疊、slack、cwd 不符、無效 ID、同時對話、`/clear` 接續、被其他紀錄佔用、競爭紀錄、存活期間計算、`CLAUDE_CONFIG_DIR`、symlink cwd、計畫補回與摘要）；`team_revive::tests` 摘要文字。
- [x] 整合測試：`wells-cli/tests/claude_resume_id_cli.rs`（statusline 綁定寫入磁碟紀錄且最新 ID 勝出、相同 ID 不再呼叫 daemon、daemon 離線時狀態列照常結束；daemon 重啟後 Revive Team 以假 `claude` 實際收到 `--resume <id>` 並在原 cwd 啟動，沒有 hash 的成員從 sandbox 內的 transcript 補回）。
- [x] pre-commit（fmt、clippy、unit、integration）通過。

## 已知限制

- 單一 session 還原（`wells resume`、App/TUI 單一 Revive、closed tabs）只受益於 statusLine 綁定，沒有 transcript 補救。
- Codex 沒有 statusLine 通道，仍只在正常結束時從 PTY 輸出取得 `codex resume <id>`。
- 每個 Claude session 在 `quota/claude-sessions/` 留下一個極小的標記檔，目前不清理。
- 摘要中的「started fresh」依規劃結果列出，即使該成員之後啟動失敗。
