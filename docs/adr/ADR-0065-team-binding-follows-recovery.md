# ADR-0065: daemon 復原 session 時，團隊綁定與父子關係跟隨復原血緣

- **Status**: Accepted
- **Date**: 2026-12-28
- **Related Features**: `F90`（延伸 ADR-0023、ADR-0053、ADR-0064）

## Context

`session.recover`（daemon 啟動時的自動復原、`wells recover`、App 的 Restart daemon）會以新的 session ID 重建保留的 session，並帶回 `meta.role`、`meta.team_id`、`meta.parent_session_id`。它不寫 `TeamStore`，也不改寫 `parent_session_id`：

- `TeamRecord.lead_session_id` 仍指向已結束的舊 ID。App 以 `TeamStore` 判定 lead，所以活著的 lead 顯示為 Teammate。
- `wells team spawn` 以 `lead_session_id` 當 parent，新 worker 的 `WELLS_PARENT_SESSION_ID` 因此是舊 ID。
- 一起復原的 worker 也帶著舊 lead 的 ID。

其他恢復路徑（CLI／TUI／App 的 resume 與 revive、重開關閉的分頁）都由呼叫端執行 `TeamStore::replace_member`，不受影響。

## Options Considered

1. **只改 App 的 badge，改看 `meta.role`**：路由仍然錯誤，而且會讓舊 lead 與新 lead 同時顯示為 lead。
2. **由客戶端依 `recovered_from_session_id` 補寫**：daemon 自動啟動、`launchd` 與 CLI 都沒有可依賴的客戶端，每個客戶端都要重做一次。
3. **daemon 在 `recover` 內處理**（採用）：所有觸發方式共用同一處，且在接受連線前完成啟動復原。

## Decision

- 血緣只來自 `RecoveryRecord` 的 `recovered_from_session_id`／`recovered_into_session_id`。不以名稱、角色或對話 hash 猜測。
- 復原成功後，若 `meta.team_id` 對應到持久化團隊，把該 session 與其血緣祖先的成員 ID 換成新 ID；只有當 `lead_session_id` 屬於這條血緣時才改成新 ID。這也會修好先前版本已經留下舊 lead 的團隊。
- 角色以 `TeamStore` 為準：血緣持有 lead 者以 `lead` 啟動；團隊已有其他 lead 時，紀錄為 `lead` 的舊 session 以 `worker` 啟動。
- parent 先於子工作復原。`parent_session_id` 沿血緣改為新 ID，只在新 ID 正在執行時套用，否則保留原值。
- 團隊檔寫入失敗時 session 保留執行，並回報 warning。
- `wells team spawn` 發現紀錄中的 lead 沒有在執行時，在 stderr 警告並提示 `wells team promote`，不自動挑選其他 lead。

## Consequences

- **Positive**：重啟 daemon 後，lead badge、`team spawn` 的 parent 與復原 worker 的 parent 一致。
- **Trade-offs / Risks**：已在執行的行程其環境變數無法更改；單獨 resume lead 時，仍在執行的 worker 會保留舊的 `WELLS_PARENT_SESSION_ID`。把舊 ID 當成新 session 的別名會影響 `kill`、`send` 等所有目標解析，不在此決策內。團隊檔沿用既有的 read-modify-write，沒有跨程序鎖。
- **Verification**：`recovery_lineage` 單元測試；`wells-cli/tests/lead_recovery_cli.rs` 以真實 daemon 崩潰重啟驗證。
