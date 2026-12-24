# F80 — 側邊欄用量改為精簡表格與 Settings 顯示開關

- **Status**: `done`
- **Dependencies**: F72（AI 用量額度面板）
- **ADR**: 無（`quota.json` 只新增一個有 serde 預設值的 UI 偏好欄位，沒有改變 IPC、Crate 邊界或既有欄位語意）

## 目標

側邊欄 USAGE 區塊改為一列一個 provider 的精簡表格：provider 圖示、5h 長條與剩餘百分比、week 長條與剩餘百分比；沒有資料的 provider 不再顯示，使用者可在 Settings › Usage 逐一關閉。

## 範圍

- `ui::quota_view`：欄位標題「5h」「week」、細長條、右對齊剩餘百分比、缺少該週期時顯示「–」；錯誤只在列上顯示小的 `!`，訊息與重置時間、來源、更新時間、方案一起放在點開後的細節。保留整個區塊收合。
- `ui::quota_ui`：只列出有數據（本機或官方 API）或已開啟查詢且查詢失敗的 provider；`QuotaSettings.sidebar_hidden`（預設空集合 = 全部顯示，舊設定檔可直接載入）。5h 欄依序取 5h、Day、其他分鐘週期；week 欄取 7d，沒有時取 Period。
- `ui::settings::usage`：新增「Show in sidebar」群組，每個 provider 一個開關，寫入 `quota.json`。
- 不含：改變剩餘量的計算方式、顏色門檻或輪詢頻率。

## Definition of Done

- [x] 單元測試：`ui::quota_table_tests`（有數據／只有錯誤／隱藏的組合、全部隱藏沒有列、缺少週期顯示「–」與剩餘百分比、週期對應到欄位、舊設定檔預設全部顯示且預設不寫出欄位、開關存檔後重新載入）。
- [x] GPUI 測試：`ui::quota_table_tests`（Settings 關閉 provider 後側邊欄列消失並寫入設定、全部關閉後整個區塊隱藏、錯誤顯示為列上標記與細節中的訊息）；`ui::quota_tests` 更新為只顯示有數據的 provider。
- [x] pre-commit（fmt、clippy、unit、integration）通過。

## 已知限制

- 只有 Day 或 Period 週期的 provider（Gemini、Cursor）會分別放在 5h／week 欄；實際週期名稱在點開後的細節中顯示。
- 只偵測到 CLI 但還沒有任何數據的 provider 不會出現在側邊欄（Settings › Usage 仍會顯示 "No data yet"）。
