# F76 — 更新後自動重開並完整還原狀態

- **Status**: `done`
- **Dependencies**: F50（本機更新）、F73（工具分頁）
- **ADR**: [ADR-0054](../docs/adr/ADR-0054-update-relaunch-and-state-restore.md)

## 目標

自動更新安裝完成後，App 自己結束並重開到新版本，回到原本的狀態，一個都不能少；daemon 與所有 session 不中斷。

## 範圍

- `wells_app::relaunch`：還原清單（`RestoreManifest`）的讀寫、缺漏比對、重開決策、`Relauncher` trait 與 `SystemRelauncher`（等待舊 pid 結束後 `open` 新 bundle）。
- 安裝成功後的重開流程：有 blocked session 或未送出文字時先確認（Restart now／Later），Later 後保留「Restart to finish the update」橫幅。
- 結束前擷取並寫入清單；啟動時套用、重新 attach、驗證，缺漏以橫幅逐項列出。
- 補上原本沒保存的狀態：視窗位置大小、目前畫面、開著的彈出視窗與 Settings 頁、草稿、未儲存的外觀設定、History 搜尋字、折疊的 Team、捲動位置。

## Definition of Done
- [x] ADR-0054（Accepted）與 ADR 索引。
- [x] 單元測試：`relaunch::tests`（清單往返、缺漏比對、重開決策、等待腳本參數、只重開自身 bundle）；GPUI 測試 `ui::update_tests`（`installing_restarts_into_the_new_app_and_keeps_state`、`unsent_text_asks_before_restarting`、`a_fresh_window_restores_the_manifest_and_lists_what_is_missing`）。
- [x] 整合測試：`wells-app/tests/update_relaunch.rs`（真實 daemon 下的快照→還原→驗證、session 中途結束時列出缺漏、等待程序在舊 pid 結束後才呼叫 opener、無法解析的清單會被移開）。
- [x] pre-commit（fmt、clippy、unit、integration）通過。

## 已知限制
- daemon 仍是舊 build，直到使用者 `wells server stop`（PTY fd 交接為未來工作）。
- 真正的結束與 `open` 新 bundle 無法自動測試。
