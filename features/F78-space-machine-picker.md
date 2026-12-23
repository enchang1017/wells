# F78 — New Space 機器選擇、遠端資料夾瀏覽與機器管理

- **Status**: `done`
- **Dependencies**: F43（遠端機器管理）、F44（遠端空間）
- **ADR**: [ADR-0056](../docs/adr/ADR-0056-space-machine-picker-and-remote-folder-listing.md)

## 目標

New Space 對話框改為 Machine → Folder → Name：可以直接選或新增遠端機器（輸入 Host/IP），資料夾可以邊打邊補完、上下瀏覽（本機與遠端皆可，遠端不需要先裝 Wells），遠端沒有可用的 Wells daemon 時顯示下一步而不是建立連不上的 Space。新增 Settings › Machines 管理機器。

## 範圍

- `wells_core::dir_listing`：本機與遠端（固定 `sh` 腳本、路徑走 stdin）資料夾列表、輸出解析、逾時與取消。
- `wells_app::machines`：機器選擇器模型、新增機器驗證、連線狀態分類、`MachineOps` 測試接縫、資料夾瀏覽狀態機。
- New Space 對話框重新設計；Settings › Machines 頁面。
- 不含：自動在遠端安裝 Wells。

## Definition of Done

- [x] ADR-0056（Accepted）與 ADR 索引。
- [x] 單元測試：`wells_core::dir_listing::tests`（指令組成、選項來自登錄檔、路徑不進 argv、拒絕換行與相對路徑、輸出解析、截斷、結束碼分類、本機列表）；`machines::folder_browser::tests`（分段、篩選、補完、進入、回上層、過期結果、快取、`~` 展開）；`machines::picker::tests`（合併去重、port 區分）；`machines::registry::tests`（新增機器驗證、IP 別名、防選項注入、匯入／改名／移除）；`machines::state::tests`（登入與相容性分類、未知主機金鑰不當成金鑰變更）。
- [x] GPUI 測試：`ui::spaces::tests`（遠端選機器 → 瀏覽家目錄 → 建立、沒有 Wells 時擋下並顯示下一步、需要登入時說明並不列表、Add machine、SSH config 主機匯入、本機 ↑↓／Tab／⌫ 瀏覽並建立）；`ui::settings::machines_tests`（測試連線、改名並同步 Space、移除不終止 session、匯入、New Space on this machine）。
- [x] 整合測試：`wells-core/tests/remote_dir_listing.rs`、`wells-app/tests/machine_picker_ssh.rs`，以 `TestSandbox` 與 `wells_test_harness::FakeSsh`（`config.ssh_bin` 指向假 `ssh`，在本機以 `/bin/sh` 執行固定腳本）驗證家目錄與子資料夾列表、惡意資料夾名稱不被執行、缺少資料夾、auth／offline 分類、逾時不留孤兒，以及新增機器後的 connected／auth required／新主機金鑰／金鑰變更／offline 分類。
- [x] pre-commit（fmt、clippy、unit、integration）通過。

## 已知限制

- 不自動在遠端安裝 Wells；只顯示下一步指令。
- 每換一個上層資料夾就是一次 SSH 連線（已列過的資料夾有快取）；名稱含換行的資料夾會顯示成兩列。
- 未在真實遠端主機上手動驗證（測試只用假的 `ssh`）。
