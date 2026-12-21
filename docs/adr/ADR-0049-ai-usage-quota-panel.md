# ADR-0049: AI 用量額度面板：先讀本機、明確同意才查官方用量

- **Status**: Accepted
- **Date**: 2026-12-22
- **Related Features**: `F72`

## Context
使用者要在左下角看到每一家 AI CLI 的額度還剩多少：5 小時窗與 7 天（每週）窗，有些廠牌是每日或帳單週期。各家資料來源差很多（2026-12-22 調查，只看欄位名稱，沒有讀取任何憑證內容）：

| 廠牌 | 本機來源 | 窗 | 官方／半官方查詢 |
|---|---|---|---|
| Codex | `$CODEX_HOME/sessions/**/rollout-*.jsonl` 的 `event_msg` › `token_count` › `rate_limits.primary/secondary`（`used_percent`、`window_minutes`、`resets_at` 或舊版 `resets_in_seconds`） | 300 分鐘＋10080 分鐘 | `codex app-server` 的 `account/rateLimits/read`（未公開文件） |
| Claude Code | 沒有寫在檔案；只在 statusLine 指令的 stdin 有 `rate_limits.five_hour/seven_day`（`used_percentage`、`resets_at`），官方文件有寫 | 5 小時＋7 天 | `GET api.anthropic.com/api/oauth/usage`（未公開），憑證在 keychain `Claude Code-credentials` |
| Gemini CLI | 沒有 | 以每日、每模型為主 | `cloudcode-pa…:retrieveUserQuota`（未公開），憑證在 keychain／`~/.gemini` |
| Antigravity（`agy`） | log 只有 429「Resets in …」 | 5 小時＋每週 | 官方文件有 `agy usage` 指令 |
| Grok CLI | `~/.grok/logs/unified.jsonl` 的 `billing: fetched credits config` › `creditUsagePercent` | 帳單週期 | 不做 |
| Cursor Agent | 沒有 | 帳單週期 | `cursor.com/api/usage-summary`（未公開） |

限制：
- 本機資料只在 CLI 有用時才更新，閒置後會過時；窗的重置時間過了以後，舊的百分比不能再顯示成「還剩 1%」。
- 未公開的端點和 log 格式隨時會變。
- 用 CLI 的 OAuth 憑證從別的 App 查用量屬灰色地帶；讀 keychain 會跳 macOS 存取提示；自己刷新 OAuth token 會輪替 refresh token，可能把使用者的 CLI 登出。

## Options Considered
1. **只讀本機**：最安全，但 Claude、Gemini、Cursor 幾乎沒資料。
2. **一律查官方**：最準，但每家都要讀憑證、連網，違反 Wells 預設不連網的原則。
3. **先讀本機，使用者逐家打開才查官方**（採用）：預設零網路、零憑證；需要的人自己打開。

## Decision
1. **純解析層放在 `wells-core::quota`**（不新增 crate）：統一型別 `QuotaSnapshot { provider, windows: Vec<QuotaWindow>, observed_at, source: Local | Api, plan }`，`QuotaWindow { kind: FiveHour | Weekly | Daily | BillingPeriod | Minutes(u32), used_percent, resets_at }`。每種格式一個純函式（Codex jsonl 行、Claude statusline JSON、Claude usage JSON、Gemini buckets、Grok log 行、Antigravity 429 行、`agy usage` 輸出、Cursor summary），缺欄位不報錯，0–100 與 0–1 統一成百分比。`resolve(snapshot, now)`：重置時間已過的窗顯示為「已重置」，超過門檻的快照標為過時並顯示「n 分鐘前」。
2. **本機讀取**在 App 背景執行：只讀最新檔案的尾端（Codex sessions 可能數十 MB），以 mtime 判斷有無變更，每 60 秒最多讀一次；讀不到就顯示「無資料」，不報錯。
3. **Claude 的本機資料**：Wells 啟動 Claude Code 時以 `--settings` 加一個 Wells 的 statusLine 包裝指令。包裝指令把 stdin 的 `rate_limits` 原子寫入 Wells 自己的狀態目錄（`<state_dir>/quota/claude.json`），再把 stdin 原樣交給使用者原本的 statusLine 指令，使用者看到的狀態列不變。**不修改** `~/.claude/settings.json`。只有 Wells 開的 Claude session 會回報。
4. **官方查詢是選擇加入**：Settings › Usage 每一家一個開關，預設全關，開關旁明寫「會讀取這個 CLI 的登入憑證並連到 <網域>，這不是官方公開的 API」。打開後：
   - 只有本機資料缺少或過時時才查，同一家最多每 5 分鐘一次，401／429 退避。
   - 憑證用時才讀，不記錄、不快取、不寫回；**絕不刷新 token**，401 時顯示「請在 CLI 重新登入」。
   - CLI 有非互動指令時優先呼叫 CLI（`codex app-server`、`agy usage`），否則才直接打 HTTPS。
   - 回應交給同一套純解析函式。
5. **介面**：左側欄底部（Wells Skill／History 上方）一個可收合的 Usage 區塊。每家一列：圖示、5 小時與 7 天兩條剩餘量條（或該家的窗）、剩餘百分比、重置倒數；過時或無資料用灰色標示；剩不到 20% 用 amber，用完用 red。點一列展開細節（資料來源、更新時間、方案）。未安裝的 CLI 不顯示。
6. **測試不碰真實資料**：所有解析用 fixture 的單元測試；讀取與包裝指令用 TestSandbox 的假 `HOME`／`CODEX_HOME`；官方查詢只測組請求與解析回應，用本地假伺服器，不連真實網路、不讀真實 keychain。

## Consequences
- **Positive**: 預設不連網、不碰憑證就能看到 Codex、Grok 和 Wells 開的 Claude session 的額度；其他家由使用者自己決定要不要打開。
- **Trade-offs / Risks**: 未公開格式會變，所以解析失敗時只隱藏那一列；本機資料可能過時，介面一律顯示更新時間；Claude 只有經由 Wells 開的 session 才有本機資料；打開官方查詢有服務條款灰色地帶，由使用者自己決定。
- **Verification**: 每種格式的單元測試（含缺欄位、舊欄位名稱、重置已過、0–1 比例）；TestSandbox 整合測試驗證只讀最新檔尾端、包裝指令會寫檔並轉交原本的 statusLine；gpui 測試驗證側欄 Usage 區塊的顏色與過時狀態；預設設定下沒有任何網路或 keychain 呼叫。
