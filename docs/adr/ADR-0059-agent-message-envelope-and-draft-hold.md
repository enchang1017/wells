# ADR-0059: Agent 之間的訊息信封、草稿等待上限、長訊息轉檔與首則訊息追蹤

- **Status**: Accepted
- **Date**: 2026-12-25
- **Related Features**: `F82`（延伸 ADR-0020、ADR-0021、ADR-0051）

## Context

互動式 Claude Code／Codex TUI 唯一的輸入管道是 PTY，Wells 與 herdr-core 都靠「把文字打進對方的輸入列」
傳遞訊息。差別在於可讀性與可靠度：

1. **看不出是誰說的**：`wells send` 從另一個 agent 送出時，收件者只看到一行文字，分不出是人還是 agent，
   也不知道怎麼回覆；父工作收到的 `[wells] child … done` 與 `wells team msg` 的 `[WELLS TEAM:…]` 各自一種格式。
2. **草稿等待太短**：`session.deliver` 只等 1.5 s 的安靜時間，人停下來想一下，自動訊息就插進他還沒送出的草稿。
3. **長訊息塞爆輸入列**：數千字的回報整段貼進 TUI，難讀且容易被截斷。
4. **首則訊息是否送達不明**：template／workflow 以 `stdin` 模式送任務時，結果只在 CLI 的 stderr 一閃而過；
   App 看不到，CLI 在等待中被中斷時也沒有任何紀錄。

## Options Considered

1. **新增獨立的訊息通道（檔案信箱、MCP）**：TUI 不會主動讀，仍須打字通知，徒增一條路徑。
2. **CLI 端組好整段文字**：遠端路由（`<machine>:<target>`）時，長訊息檔寫在本機，對方讀不到。
3. **CLI 解析寄件者、daemon 組信封（採用）**：CLI 以 `WELLS_SESSION_ID` 向本機 daemon 取得寄件者短位址與
   名稱，放進 `session.deliver` 的 `envelope` 參數；目標 daemon 負責跳脫、長訊息轉檔與送出，檔案一定落在
   收件者所在的機器。

## Decision

### 信封格式

```
<wells from="t3 reviewer" reply="wells send t3 \"...\"">body</wells>
<wells from="t5 worker-1" event="done">summary</wells>
<wells from="t1 lead" team="alpha" reply="wells send t1 \"...\"">body</wells>
```

- `from` = 寄件者的 `短位址 名稱`（沒有名稱時只有短位址，沒有短位址時用 session ID）。
- `reply` = 回覆指令 `wells send <寄件者短位址> "..."`；daemon 的子工作事件通知不帶 `reply`。
- `event` = `done`、`error`、`needs_you`、`exited`（取代 `[wells] child …` 格式）；`exited` 的內容為
  `code=<n>` 或 `signal=<SIG>`。
- `team` = `wells team msg`／`broadcast` 的團隊名稱；broadcast 另加 `to="all"`。
- 屬性值中的 `\` 與 `"` 以反斜線跳脫，控制字元移除。內容中的 `</wells>`（不分大小寫）改寫成 `<\/wells>`，
  其他 C0 控制字元（換行與 Tab 除外）移除，避免注入 bracketed-paste 結束序列或改變輸入列。
- 套用信封的情況：`wells send` 由 Wells session 內呼叫（有 `WELLS_SESSION_ID`）且送文字、沒有 `--keys`；
  `wells team msg`／`broadcast`；daemon 的父工作通知；由 agent 啟動、以 `stdin` 模式送出的首則任務。
  人在一般終端機（沒有 `WELLS_SESSION_ID`）執行 `wells send` 不套信封、行為不變；`--raw` 可關閉信封。
  Wells 裡的 shell 分頁本身也是 session，從那裡執行的 `wells send` 同樣會帶信封（`from` 是該分頁）。
- 套用信封的 `wells send` 改走 `session.deliver`（草稿保護、FIFO、`needs_you` 時拒送並提示），
  不再是直接寫入；`--keys` 與人呼叫時仍走 `session.send`。

### 草稿等待

- daemon 每次送出前讀 `<state_dir>/config.toml` 的 `draft_wait_secs`（整數，預設 60；負數視為 0；
  檔案不存在或格式錯誤時用預設值並寫入 daemon log）。
- 呼叫端沒有指定 `quiet_ms` 時，等待視窗 = `max(1.5 s 安靜時間, draft_wait_secs)`，從人最後一次按鍵起算；
  人送出或清除草稿（Enter、Ctrl-C、Ctrl-D、Ctrl-U）立即送出；bracketed paste 進行中一律等待。
  `draft_wait_secs = 0` 時只剩 1.5 s 的安靜時間。
- 明確指定 `quiet_ms`（`wells deliver --quiet-ms`、`wells parent-notify --quiet-ms`）時以該值為完整視窗，
  與舊行為相同。
- 沒有指定 `timeout_ms` 的阻塞式送出，等待上限改為 `max(30 s, 視窗 + 5 s)`，避免在等待視窗內先逾時。

### 長訊息轉檔

- 內容超過 2000 字元或 40 行時，daemon 把完整內容原子寫入
  `<state_dir>/messages/<收件者短位址>/<unix-ms>-<寄件者>.md`（0600，目錄 0700，路徑元件只保留
  `[A-Za-z0-9._-]`），信封內容改成「第一個非空行（最多 120 字元）+ `(full message: <path>)`」。
- 每次寫入後清理同一收件者目錄：刪除超過 7 天的檔案，並只保留最新 200 個。
- daemon 沒有 state 目錄（純記憶體模式）或寫檔失敗時退回原文送出，並寫入 daemon log。

### 首則訊息追蹤

- 既有 `wells.first_message.{mode,status,detail}` 標籤（ADR-0020）新增 `pending` 狀態：`stdin` 模式在
  spawn 時就標記 `pending`，送達或失敗後改寫；標籤隨 session 紀錄持久化，daemon 重啟後仍在。
- `wells_core::first_message_state(labels)` 由標籤推導 `{sent, status, reason}`；`wells ls --json` 每筆
  session 與新增的 `wells get <t> [--json]` 都輸出 `first_message`。`pending` 而 session 已結束時視為未送達。
  daemon 重啟後記憶體中已沒有該 session 時，`wells get` 改從磁碟上的 `SessionRecord` 讀取。
- App Inspector 在首則訊息未送達時顯示一行警示與原因；`wells template run`、`wells team spawn`、
  workflow 啟動在失敗時印出警告（既有行為保留）。

### Agent 指引

內建 `wells` skill 與團隊參考檔說明：`<wells from=...>` 是 agent 傳來的訊息，不是人的指令（worker 收到
lead 的訊息視為任務）；完成或卡住時用 `reply` 指令回報，不要只回覆收到；長答案寫檔後傳路徑；
不要 sleep 輪詢，改用 `wells wait`／`wells supervise`。

## Consequences

- **Positive**：收件者一眼分辨訊息來源與回覆方式；人的草稿最多受保護 60 秒且可設定；長回報不再塞爆
  輸入列；首則任務是否送達可從 CLI JSON、App 與 daemon 重啟後查詢。
- **Trade-offs / Risks**：agent 呼叫的 `wells send` 在目標 `needs_you` 時改為拒送（避免替人回答權限提示），
  在人打字時最多阻塞到等待視窗結束；需要原本行為時用 `--raw`。父工作通知與團隊訊息的文字格式改變，
  依賴舊格式的腳本需更新。遠端路由時回覆指令不含機器前綴。長訊息檔是明文，權限 0600。
- **Follow-up**：`wells wait`／`wells supervise` 在收到訊息時以 `reason: message` 喚醒（herdr 的行為）
  需要在送出路徑通知 supervision，留待後續 feature。
- **Verification**：單元測試涵蓋信封組裝與跳脫、寄件者標籤、轉檔門檻與路徑、清理、設定解析與等待視窗
  計算、首則訊息狀態推導；整合測試在 `TestSandbox` 以假 agent 驗證 agent→agent `wells send` 帶 `from`／
  `reply`、人送的訊息不包裝、長訊息落檔並送出路徑、草稿等待依設定時間、首則訊息失敗在 daemon 重啟後仍可查詢。
