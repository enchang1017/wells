# F72 — AI 用量額度面板（5 小時／7 天剩餘量）

- **Status**: `in_progress`
- **Dependencies**: F71（Settings 改版，Usage 設定頁放在新版 Settings）
- **ADR**: [ADR-0049](../docs/adr/ADR-0049-ai-usage-quota-panel.md)

## 目標

左側欄底部顯示每一家 AI CLI 的額度剩餘量：Claude Code、Codex 的 5 小時與 7 天窗，Antigravity 的 5 小時與每週窗，Gemini CLI 的每日窗，Grok、Cursor 的帳單週期。預設只讀本機資料，不連網、不讀憑證；讀不到的廠牌由使用者在 Settings › Usage 逐家打開官方查詢。

## 範圍

### 第一階段：本機資料（預設）
- `wells-core::quota`：統一型別、各格式純解析、`resolve`（重置已過、過時判斷）。
- Codex：讀最新 `rollout-*.jsonl` 尾端的 `token_count.rate_limits`。
- Grok：讀 `~/.grok/logs/unified.jsonl` 尾端的 billing 記錄。
- Antigravity：從 log 的 429「Resets in」推出「用完，幾點重置」。
- Claude：Wells 開 Claude Code 時加 statusLine 包裝指令，寫 `<state_dir>/quota/claude.json`，再轉交使用者原本的 statusLine。
- 側欄底部 Usage 區塊：每家一列，剩餘量條、百分比、重置倒數、更新時間；可收合，狀態記住。

### 第二階段：選擇加入的官方查詢
- Settings › Usage：每家一個開關（預設關），附說明：會讀哪個憑證、連哪個網域、這不是公開 API。
- Claude `/api/oauth/usage`、Gemini `retrieveUserQuota`、Codex `codex app-server` 的 `account/rateLimits/read`、Antigravity `agy usage`、Cursor `usage-summary`。
- 只在本機資料缺少或過時時查；每家最多每 5 分鐘一次；401／429 退避；不刷新 token。

## Definition of Done
- [ ] 每種格式的單元測試：完整、缺欄位、舊欄位名稱、重置已過、0–1 與 0–100。
- [x] TestSandbox 整合測試：假 `HOME`／`CODEX_HOME`；只讀最新檔尾端；包裝指令寫檔並把 stdin 原樣轉交原本的 statusLine。
- [x] gpui 測試：Usage 區塊各狀態（正常、低於 20%、用完、過時、無資料）與收合。
- [ ] 預設設定下沒有任何網路請求或 keychain 讀取（測試驗證）。
- [ ] 官方查詢只用本地假伺服器測試。
- [ ] 截圖確認側欄底部排版。
- [ ] 文件：README 功能列、ADR-0049 改為 Accepted。
