# F88 — 版本不符警告上的「Restart daemon」按鈕

- **Status**: `done`（真實 GUI 點擊未由人工驗收；以 GPUI 測試與沙盒整合測試驗證，見「測試策略」）
- **Dependencies**: F39（`session.preserve`／啟動時自動恢復）、F50（安裝與更新造成 app／daemon 版本不同）
- **ADR**: [ADR-0064](../docs/adr/ADR-0064-app-initiated-daemon-restart.md)

## 目標

App 更新後舊 daemon 仍在執行時，讓使用者在警告橫幅上一鍵換成 app 打包的 daemon，並在停止前選擇要保留哪些 session；保留的 session 由新 daemon 自動恢復，pane 自動接回。

## 範圍

- 本機連線的版本警告（Binary／Protocol mismatch）右側顯示「Restart daemon」按鈕；遠端連線不顯示。
- 警告文字提到按鈕並保留 `wells server stop --force` 後備指令。
- 確認視窗：列出執行中的 session，預設全選；每列說明 `conversation resumes`、`agent starts a new conversation in <dir>` 或 `reopens in <dir>; the running program ends`；Cancel／Restart。沒有 session 時只顯示簡單確認。
- 重啟：保留勾選者（失敗即中止、不停止、復原已改的保留狀態）→ 優雅停止，逾時才強制 → 重新允許自動啟動打包的 `wells` → 重連 → 以 `recovered_from_session_id` 重綁 pane → 重新比對版本 → 結果橫幅。
- 執行中按鈕停用並顯示進度。
- wells-core：自動啟動的 daemon 子行程在背景回收，避免 zombie 讓存活判斷出錯。

## 不在範圍內

- 新增 RPC 或修改協定。
- 遠端 daemon 的重啟（由 F79 的安裝／更新流程處理）。
- 保留 shell 前景程式的執行狀態。

## 驗收條件

1. 本機版本不符時出現按鈕；警告消失或遠端警告時不出現。
2. 按下後列出執行中的 session，全部預設勾選，說明文字依 agent／shell 與是否有已知對話而不同；沒有 session 時為簡單確認。
3. 任一保留失敗 → 顯示錯誤，daemon 未停止（PID 不變），已變更的保留狀態被復原。
4. 成功 → 舊 daemon 停止、新 daemon 自動啟動（新 PID）、只有勾選的 session 回來、`recovered_from_session_id` 等於舊 ID、綁在舊 ID 的 pane 改綁新 ID 並重新 attach。
5. 重啟後版本仍不符 → 結果訊息指出 socket 可能被其他行程佔用。
6. 結果橫幅顯示恢復數量與未恢復的 session 及原因；可關閉。
7. 執行中按鈕停用並顯示進度文字。

## 測試策略（AGENTS.md §3）

- **Unit**（`crates/wells-app/src/daemon_restart/tests.rs`、`daemon_version.rs`）：22 個純邏輯案例，涵蓋驗收 1、2、5、6 的邏輯與 UI 狀態機。
- **GUI**（`crates/wells-app/src/ui/daemon_restart_tests.rs`）：按鈕顯示／隱藏、daemon 離線時按下只回報錯誤、確認視窗勾選與取消、確認後按鈕停用、完成後 pane 重綁與結果橫幅（驗收 1、2、6、7）。
- **Integration**（`crates/wells-app/tests/daemon_restart.rs`，`TestSandbox`）：測試執行檔本身作為沙盒 daemon（`--ignored` 進入點），經 `WELLS_BIN` 包裝腳本讓 backend 真的走自動啟動路徑；驗收 3、4，加上重啟時間低於優雅逾時一半、零孤兒。
- 不連線、不停止真實 daemon（`/tmp/wells-<uid>/daemon.sock`）。

## Definition of Done

- [x] ADR-0064
- [x] 按鈕、確認視窗、進度與結果橫幅
- [x] 保留、優雅後強制停止、自動啟動、pane 重綁、版本重驗
- [x] Unit、GUI、Integration 測試
- [x] `pre-commit` 全數通過
- [ ] 在真實更新情境（舊版 daemon）由人工點擊驗收
