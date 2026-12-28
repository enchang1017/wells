# F90 — 復原 Team Lead 後團隊綁定與父子關係跟隨新 session

- **Status**: `in_progress`（尚未安裝到真實環境驗收；以單元測試與沙盒整合測試驗證）
- **Dependencies**: F39（保留與復原）、F75（團隊成員與 Revive）、F88（Restart daemon）
- **ADR**: [ADR-0065](../docs/adr/ADR-0065-team-binding-follows-recovery.md)

## 目標

daemon 重啟並復原 Team Lead 後，團隊紀錄、lead badge、新開的 worker 與一起復原的 worker 都認得新的 lead session。

## 範圍

- `session.recover`（啟動時自動復原、`wells recover`、App 的 Restart daemon）更新 `TeamStore` 的 lead 與成員。
- 復原 worker 的 `parent_session_id` 與 `WELLS_PARENT_SESSION_ID` 指向復原後的 parent。
- 先前版本留下舊 lead 的團隊，在下一次復原時依血緣修正。
- `wells team spawn` 對沒有在執行的 lead 發出警告。

## 不在範圍內

- 改寫已在執行的行程環境變數，或把舊 session ID 當成新 session 的別名。
- 跨團隊重導向、自動挑選新的 lead。
- F89 的遠端分頁修復。

## 驗收條件

1. 保留的 lead 經 daemon 重啟復原後，`lead_session_id` 是新 ID，成員清單不含舊 ID；連續重啟兩次仍成立。
2. 之後 `wells team spawn` 的 worker，其 metadata 與行程環境中的 parent 都是新 lead。
3. 一起復原的 worker 其 parent 是新 lead，角色仍是 worker。
4. 其他團隊的 lead 不變。
5. 已被 promote 取代的舊 lead 復原後是 worker，不奪回 lead。
6. 團隊的 lead 沒有在執行時，`wells team spawn` 在 stderr 警告並提示 `wells team promote`。

## 測試策略（AGENTS.md §3）

- **Unit**（`crates/wells-core/src/recovery_lineage.rs`）：血緣追溯、循環防護、復原順序、角色、成員替換、其他團隊不受影響。
- **Integration**（`crates/wells-cli/tests/lead_recovery_cli.rs`，`TestSandbox`）：真實 daemon 崩潰重啟，驗收 1–6。

## Definition of Done

- [x] ADR-0065
- [x] 復原路徑更新團隊綁定與 parent
- [x] 失效 lead 的 spawn 警告
- [x] Unit、Integration 測試
- [x] `pre-commit` 全數通過
- [ ] 安裝新版後於真實團隊驗收
