# F73 — ⌘P 工具彈出視窗與釘選成分頁

- **Status**: `done`
- **Dependencies**: F49（內建面板）、F52（Quick Go To）、F57（Dev Tools）、F58（Jira）、F59（History）、F67（Git graph 視圖）
- **ADR**: [ADR-0050](../docs/adr/ADR-0050-tool-popup-and-pinned-tool-tabs.md)

## 目標

Git、Jira、Dev Tools、History、Inbox 用同一個入口模式：⌘P 選工具（或原本的快捷鍵）→ 浮動視窗，Esc 關閉 → 右上角釘選變成頂部分頁列的一個分頁，可切換、可關閉。Git 跟著 Team（有 Team 脈絡時）或 Space 走；舊的 Git 整頁與 Git Changes 小面板退役。

## 範圍

- `ToolKind` 與 `WorkspaceTab.tool`（向後相容的 `layout.json` 欄位）。
- ⌘P Tools 區段：空查詢列出全部工具，有查詢時依名稱與別名比對。
- 浮動視窗 `tool-popup`：標題、釘選 `tool-popup-pin`、關閉 `tool-popup-close`；Esc 關閉。
- 工具分頁：分頁標籤 `tool-tab-<kind>`，內容區畫工具，`tool-tab-unpin` 變回浮動視窗；唯一分頁關閉時降級為空終端分頁。
- ⌘⇧G、⌘⇧J、⌘⇧K、⌘Y 改開工具（已有分頁就切過去）。
- Git：Team 標頭的 Git 與 ⌘P「Git · <team>」以 Team 脈絡開工具；Git Changes 停駐面板移除，相關動作改開 Git 工具的 Changes 模式。

## Definition of Done
- [x] ADR-0050（Accepted）與 ADR 索引。
- [x] 單元測試：`ToolKind` 解析／序列化、舊 layout 可讀、未知種類降級、`None` 不寫出、釘選新增／重用、唯一分頁關閉降級、解除釘選。
- [x] GUI 測試：⌘P Tools 區段、開浮動視窗、Esc 關閉、釘選成分頁並可切回、關閉工具分頁、⌘⇧G 開浮動視窗、Git Changes 面板不再出現。
- [x] 既有 Git、Jira、Dev Tools、History 測試改用新入口後全數通過。
- [x] 截圖：`wells-git-visual` 新增 `13-pinned-tab.png`（Git 釘成分頁），其餘 Git 截圖改在浮動視窗內。
- [x] pre-commit（fmt、clippy、unit、integration）通過。
