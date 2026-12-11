# ADR-0012: TUI 與 GPUI 的 Agent Team Dashboard、Agent Panel 與 History Revive UI

- **Status**: Accepted
- **Date**: 2026-12-11
- **Related Features**: `F19`, `F20`

## Context
在完成底層資料模型、Team 編排與強化版 Needs You（ADR-0010, ADR-0011）後，`wells-tui`（F12）與 `wells-app`（F13）目前仍只呈現扁平 session 列表與兩欄 split，無法直覺呈現：
- 誰是 Team Lead、誰隸屬哪個 Team、各成員分別是哪家 Agent（Icon 與品牌色）。
- 哪些 Agent 正在 `Needs You` 等人類回覆，以及如何在 Dashboard 內直接 Quick Reply。
- 單一 Agent 的詳細資訊（Session Hash、原生 resume 指令、角色、git 狀態、狀態時間軸）。
- 歷史 Session 與歷史 Team 的搜尋與一鍵 Revive。

## Decision
1. **共用視覺語彙與純資料 ViewModel**：
   - Agent 識別（icon glyph / icon key / accent color）統一取自 `wells-core::adapters`，確保 CLI、TUI、GPUI 一致。
   - Team Tree 排序規則：
     1. 頂部固定 **Needs You 優先區**（顯示等待秒數、Team 名稱、Agent 徽章、卡關訊息，並支援 inline Quick Reply）。
     2. 主列表改為 **Team Tree 分組視圖**：每個 Team 顯示標題列與 `👑 LEAD` 節點，其下縮排呈現 `worker` 節點；未歸屬 Team 的 session 歸入 `Solo Sessions`。
2. **`wells-tui` 升級（F19）**：
   - 新增可切換右側 **Agent Panel**（快捷鍵 `i` 切換）：顯示 Agent Kind、Team/Role、Session Hash、原生 Resume 指令、CWD / Git 分支與髒檔數（非同步快取，不卡 UI 渲染迴圈）、最近狀態轉換時間軸。
   - 新增 **Quick Reply Bar**（快捷鍵 `r`）：針對目前選取或第一個 `Needs You` session 直接輸入回覆或按數字選取建議選項，呼叫 `session.quick_reply`。
   - 新增 **History / Revive Overlay**（快捷鍵 `H`）：直接讀取 `SessionStore` 與 `TeamStore`，支援關鍵字篩選，按 `Enter` 一鍵 `revive` 該 session 或整個 Team。
3. **`wells-app`（GPUI）升級（F20）**：
   - **Agent Icons & Role Badges**：在 Sidebar、Tab 列與 Pane 標頭繪製高辨識度 Agent 徽章與品牌色（`agy`, `claude`, `codex`, `grok`, `gemini`, `cursor`, `opencode`, `shell`），Team Lead 標示 `LEAD` 皇冠標章。
   - **Team Tabs & 彈性佈局**：實作頂部 **Team Tabs**（`All` + 各活躍 Team 分頁）與 `Single / 2-Pane Split / 2x2 Grid` 佈局切換，狀態持久化於 `layout.json`（保留未知欄位並向後相容 F13）。
   - **Needs You Banner + Quick Reply**：有等待人類的 Agent 時，頂部呈現高對比 Needs You 通知條，支援點擊一鍵聚焦或直接輸入回覆送出。
   - **Dockable Agent Inspector Panel**：可開合右側面板，顯示 Session Hash（含一鍵複製 resume 指令）、Team 階層、狀態時間軸、Git 摘要與快捷操作（`Revive` / `Promote Lead` / `Kill`）。
   - **Agent History Drawer**：可搜尋歷史 Session 與歷史 Team，一鍵復活單人或整支團隊。

## Consequences
- **Positive**: 終端派（TUI）與桌面派（GPUI）都能獲得一致的跨廠牌 Team 指揮體驗；所有複雜狀態邏輯（Tree 分組、排序、History 篩選、Quick Reply、Layout 序列化）均抽為純函式 ViewModel，維持高密度低成本 Unit Test 覆蓋。
- **Trade-offs / Risks**: Git 狀態查詢若同步跑在主渲染執行緒會卡頓，因此必須在背景 task 輪詢/快取，UI 只讀快取快照。
- **Verification**:
  - Unit tests：Team Tree 建構與排序、Agent Icon/Color 對應、Quick Reply 狀態機、History 過濾、GPUI `layout.json` 含 Team Tabs/Grid/Inspector 往返相容性。
  - Integration tests：`wells-tui` 與 `wells-app` backend 在真實 `TestSandbox` daemon 下同步 Team 階層、Quick Reply、以及 history/revive 指令往返。
