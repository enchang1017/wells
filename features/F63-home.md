# F63 — Midnight 靜態首頁

- **Phase**: Design
- **Status**: `done`
- **Dependencies**: F25

## 目標

以 App 圖示的炭黑背景、暖金細線與星芒襯托原生 Midnight 配色的工作區。訪客可在桌機或手機上試用模擬的 Agent 核准流程、切換 CLI 範例，並查看背景工作階段與 macOS 安裝說明。

[site/index.html](../site/index.html) 內嵌樣式、腳本與圖示。直接開啟檔案即可預覽，也可將 `site/` 作為靜態網站根目錄，無需建置。示範只更新頁面內容，不會執行 CLI 或啟動 Agent。

## Definition of Done

- [x] 從三款提案中確認採用 Midnight，保留 App 圖示與原生工作區各自的配色。
- [x] 確認單檔首頁與核准的預覽逐位元組相同，所有顯示所需資源均已內嵌。
- [x] 以 DOM 測試驗證圖示、頁內連結、Agent 選取、核准、拒絕、重設、三段 CLI 範例、複製指令備援與安裝問答。
- [x] 通過 `./scripts/verify.sh`。
