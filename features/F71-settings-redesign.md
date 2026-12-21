# F71 — Settings 重新設計：固定尺寸與左側導覽

- **Phase**: Design
- **Status**: `done`
- **Dependencies**: F34, F47, F61
- **ADR**: 不需要（只改 UI 版面與導覽，不動 IPC、crate 邊界、權限或測試架構）

> 使用者回饋：切換 Settings 分頁時視窗大小會跳；分頁放在上方不常見，設定類 App（Raycast、Linear、macOS 系統設定）都用左側導覽；各頁風格不一（✓／○ 文字、圓點 pill、外框 chip、stepper 卡片混用）；按鈕看起來像純文字；長路徑與 feed 網址直接塞成一段文字；「已是最新版」用琥珀色；區塊標題與內文同一級；Layout 面板清單仍列出 Radar；Display 看不出每個選項的作用與目前狀態。

## Definition of Done

- [x] Settings 固定約 880×600，依視窗扣 24px 邊界縮小；每一節尺寸相同，只有右側內容區捲動
- [x] 標題列「Settings」與 Close · Esc；左側 200px 導覽分三組：Workspace（General、Appearance、Shortcuts、Layouts）、Integrations（Extensions、Dev Tools、Import）、App（Updates）；選取項有底色與 accent 邊；Shortcuts 顯示衝突數、keymap 警告與 Appearance 的偏好警告顯示「!」、Appearance 有未存變更顯示「Unsaved」；選擇器 `settings-nav-<id>`
- [x] 每頁有標題、一行說明（`settings-page-<id>`），設定依群組放在框線卡片；每列為標籤、說明、右側控制項
- [x] 統一控制項：布林值一律用 On/Off 開關；互斥選項一律用同一種分段 chip；stepper 放在同一種列；按鈕有框線（主要動作為 accent 底）
- [x] General：Team sidebar、Agent inspector、Radar（`layout.radar_open`）、Compact controls；偏好與 keymap 警告摘要
- [x] Appearance：主題縮圖卡、字型清單（以該字型顯示並標示目前選取）、字級／行高／字寬、捲動速度、自然捲動、提示音、通知條件；底部固定 Reset Defaults／狀態／Cancel／Save，草稿預覽、取消與儲存行為不變
- [x] Layouts：分段選版面、Duplicate／Reset／Delete／Reload 按鈕、每個面板一列開關並寫出所在 dock，不再列出 Radar；dock 尺寸與資料夾移到 Details（路徑以 ~ 縮短並可 Copy）
- [x] Import：Herdr 改為「Import from Herdr」列加 Scan 按鈕，展開後群組用開關、Overwrite 開關、Import／Undo／Confirm 按鈕；Agent history 每個來源一列開關
- [x] Updates：版本、Check now／Install／Roll back、更新模式分段與說明、背景檢查開關；feed 與背景排程移到 Details；一般訊息為中性色，只有錯誤用琥珀色（`UpdatesUi::notice_warn`）
- [x] 以前開 `SettingsTab::Workspace` 的呼叫改開對應的節：Layout／Panel 動作→Layouts，Herdr→Import，`extension.invoke`→Extensions
- [x] 設定 UI 從 `ui.rs` 移到 `crates/wells-app/src/ui/settings/`（`mod`、`widgets`、`general`、`appearance`、`shortcuts`、`test_support`、`tests`、`visual`）；各節原有的 `*_settings.rs` 改用共用元件；移除 `team_workspace::setting_row`
- [x] 測試與原生截圖

## 驗收結果 (2026-12-22)

- **GPUI headless**：`ui/settings/tests.rs` 3 項——逐一點每個導覽項目並確認 `settings-modal` 在 1440×900 與 720×520 各節尺寸相同（尺寸跳動回歸）、每節標題存在；`PanelFocus`／`LayoutTogglePanel`／`ExtensionInvoke`／Herdr 開到對應的節；General 的 Radar 開關有效且 Layouts 不再列出 Radar。既有 GUI 測試改用 `settings-nav-*`，內容超出時以 `test_support::click_in_settings` 捲到目標再點擊。
- **原生截圖**：`wells-settings-visual`（`scripts/gui-visual.sh settings [out-dir]`）在隔離狀態目錄、不啟動 daemon 下存 1440×900 各節、Appearance 與 Layouts 捲動後畫面，以及 1080×720 的 Appearance，並逐張檢視、修正（主題卡一列放滿、快捷鍵按鈕對齊、頁首與捲動內容加分隔線）。
- **已知限制**：路徑無法直接反白選取，改提供 Copy 按鈕；截圖工具沒有 Updates 環境與 Herdr 計畫，只拍到這兩頁的未設定狀態。
