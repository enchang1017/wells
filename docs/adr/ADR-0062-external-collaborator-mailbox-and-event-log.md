# ADR-0062: 外部協作者身分、任務歸屬、信箱與可續傳事件紀錄（F85，延伸 ADR-0051、ADR-0059）

- **Status**: Accepted
- **Date**: 2026-12-27
- **Related Features**: `F85`（延伸 ADR-0021、ADR-0022、ADR-0051、ADR-0059；以 ADR-0061 的外部呼叫者契約為前提）

## Context

F84 讓外部 agent（Hermes）能以 CLI 開 worker、`wells wait` 等待、讀回與收尾，但仍有缺口：

1. **沒有身分與歸屬**：外部呼叫者沒有 `WELLS_SESSION_ID`，worker 不知道任務是誰派的、要回覆到哪裡；`wells send` 從外部送出時不套信封（ADR-0059），與人送的文字無法區分。daemon 端也無法限制它只碰自己開的 session——目前任何同 uid 行程都能對任何 session `send`／`rm --force`。
2. **事件只有即時串流**：`events.subscribe` 只推送連線期間的 `DaemonEvent`（`SessionSpawned`、`SessionStatusChanged`、`SessionMetaUpdated`、`SessionExited`、`SessionRemoved`），斷線期間的 `done`／`error`／`needs_you` 會遺失；沒有游標，無法續傳。
3. **投遞狀態不夠細**：`session.deliver` 回傳 `DeliveryStatus::{sent, queued, timed_out, cancelled, blocked_refused, duplicate_ignored}`。`sent` 只代表「位元組寫進 PTY 且（F74）Enter 經過驗證」，不代表 agent 讀懂或回覆；外部協作者需要「已排隊／已打進 PTY／已回覆」三者不可混淆。
4. **成果是自由文字**：父工作通知（ADR-0051）只帶一行 reason；外部審查者需要摘要、分支／commit、測試證據、產物、阻礙等結構化欄位。
5. **Hermes 收件能力未經端到端驗證**：本機 Hermes 原始碼有 webhook 平台（HMAC 簽章的 HTTP 路由，可觸發 agent turn）、`api_server` 平台（`hermes peer run` 的非同步 run）、cron 與 kanban，但都需要使用者自行設定並啟動 gateway，Wells 不得代為設定；在未驗證前，不能把「寫進某處」宣稱為「Hermes 已收到」。

既有授權模型：daemon socket `0600`、所在目錄 `0700`（`server.rs`、`paths.rs::ensure_dirs`），沒有 token；同 uid 行程即被信任。

## Options Considered

1. **每個外部協作者配一個假 PTY session，沿用 F82 信封與父工作通知**：零新協定。缺點：外部 agent 不讀 PTY；通知被打進一個沒人看的終端，等於沒送達；假 session 汙染 App 與團隊視圖。
2. **只靠 `events.subscribe` + 外部自行過濾**：缺點：無法續傳、無歸屬、無法強制範圍。
3. **以 HTTP／webhook 直接推送到 Hermes**：缺點：需新增 HTTP client 依賴與 Hermes 端設定；Hermes 簽章與路由行為尚未端到端驗證；把傳輸綁死在單一外部系統。
4. **daemon 內的協作者模型：持久化身分、任務歸屬、信箱、單調遞增序號的事件紀錄與游標；外部系統透過可插拔的 bridge 消費（採用）**。第一版 bridge 只提供已能自我驗證的 sink（NDJSON stdout、檔案佇列），Hermes webhook sink 列為後續、需先完成手動驗證。

## Decision

### 身分與授權

- `CollaboratorRecord { id, display, created_at_ms, allowed_roots: Vec<PathBuf>, token_sha256 }` 持久化於 `<state_dir>/collab/<id>/collaborator.json`（目錄 `0700`、檔案 `0600`、原子寫入）。`id` 規則 `^[a-z0-9][a-z0-9-]{0,47}$`，`user`、`wells`、`wells-*` 保留。
- `wells collab register <id> --root <dir> [--root …]`（只能由人或外部呼叫者執行；從 Wells session 內呼叫一律拒絕）：產生 32 bytes 隨機 token，寫入 `<state_dir>/collab/<id>/token`（`0600`），daemon 只存雜湊。`--root` 為必填，是此協作者可派工的工作目錄上限（canonicalize 後比對前綴）。
- 授權分三層，誠實標示能力上限：
  1. **既有邊界**：socket `0600`／`0700`。新增 `getpeereid` 檢查連線對端 euid 等於 daemon euid（縱深防禦）。
  2. **協作者 token**：所有 `collab.*` 方法帶 token，daemon 比對雜湊。目的：避免不同外部 agent 互相混用身分、避免意外操作；**不是**對抗同 uid 惡意行程的安全邊界（同 uid 可讀 token 檔），文件明寫。Keychain 保管 token 不在範圍內，留待可能的未來 ADR。
  3. **反冒充**：以 `LOCAL_PEERPID` 取得對端 pid，若該 pid 或其任一祖先行程（最多 64 層）的 pgid 或 sid 等於任何受管 session 的 pgid，拒絕以協作者身分呼叫（`-32010 collaborator_call_from_session`）。這讓 Wells 裡的 worker 無法以 `--as` 冒充派工者；單純 `setsid` 會由祖先鏈認出；但雙重 fork 後改由 launchd 收養的行程認不出來，屬同 uid 信任範圍內的已知限制。例外（Decided (default, reviewable)）：`wells collab register <id> --bind-session <wells-session>` 可明確綁定一個受管 session（例如在 Wells pane 內執行的 Hermes），其 process group 的呼叫可代表該協作者；綁定記錄 session ID 與 pgid，session 結束即失效。
- 訊息內容永遠不構成授權：daemon 不解析訊息文字來決定任何權限；`collab.*` 不提供 `allow_while_blocked`，不呼叫 `session.quick_reply`，不送 `--keys`。

### 任務歸屬與範圍

- `collab.dispatch { as, token, name, cwd, agent, args, first_message, client_task_id? }`：檢查 `cwd` 在 `allowed_roots` 內且存在、`agent` 為已註冊 adapter（不接受任意 shell 指令；`shell` kind 拒絕），然後呼叫既有 spawn 路徑，加標籤 `wells.owner=collab:<id>`、`wells.task=<task_id>`，建立 `TaskRecord { task_id, owner, session_id, cwd, created_at_ms, state, last_result? }`（持久化於 `<state_dir>/collab/<id>/tasks/<task_id>.json`）。`client_task_id` 去重：同值重送回傳原任務。
- 範圍規則（daemon 強制）：`collab.send`／`collab.read`／`collab.close` 只接受該協作者持久化且未關閉的 `TaskRecord` 所屬 session（及其以 `--parent` 開出的子孫）；`wells.owner` 標籤只供顯示，改標籤不會改變範圍。其他目標回 `-32011 not_owned`。`collab.close` = kill（ADR 既有 `killpg` 流程）+ remove。協作者永遠無法對使用者的其他 session 送字、讀取或關閉。
- 一般 CLI（`wells send`、`wells rm`）行為不變；這些範圍規則只在 `collab.*` 路徑強制。外部協作者的 skill（F84 參考檔更新）要求只用 `wells collab …`。

### 信箱與訊息

- **協作者 → worker**：`collab.send { task, body, client_msg_id? }` 指派 `msg_id`（`m-<unix-ms>-<rand>`），以 F82 的 `session.deliver` 內部路徑送出，信封：
  ```
  <wells from="collab:friday" msg="m-1767…" reply="wells send collab:friday --re m-1767… \"...\"">body</wells>
  ```
  `idempotency_key = collab:<id>:<client_msg_id 或 msg_id>`，沿用 F37 去重；草稿等待、`needs_you` 拒送、長訊息轉檔全部沿用 ADR-0059。
- **worker → 協作者**：新目標語法 `wells send collab:<id> [--re <msg_id>] "text"`，只接受有 `WELLS_SESSION_ID` 且屬於該協作者任務（或其子孫）的呼叫者；內文隨 `message` 事件寫入 `events.jsonl`；超過 ADR-0059 門檻的內容改存 `<state_dir>/collab/<id>/inbox/<msg_id>.md`（`0600`），事件只帶路徑。非歸屬 session 呼叫回 `not_owned`。
- **投遞狀態**（`MessageRecord.state`，單調前進，每次轉換發 `delivery` 事件）：
  - 協作者 → worker：`accepted`（已指派 id 並持久化）→ `queued`（在草稿等待佇列）→ `typed`（`DeliveryStatus::Sent`：位元組寫入 PTY 且 Enter 經 F74 驗證）→ `replied`（收到 `--re` 該 id 的 worker 訊息）；終止失敗 `timed_out`、`blocked_refused`、`cancelled`、`duplicate_ignored`。`typed` 明確**不**代表 agent 已讀或理解。
  - worker → 協作者：`stored`（寫入信箱）→ `fetched`（消費者讀到該事件序號）→ `acked`（消費者 `collab.ack` 超過該序號）。bridge 另記 `forwarded:<sink>`（sink 回報成功，例如檔案原子寫入完成），**不**等同「Hermes agent 已收到」。
- 不宣稱 exactly-once：事件與訊息皆為 at-least-once，以 `seq`、`msg_id`、`event_id` 讓消費者去重。

### 事件紀錄與游標

- 每個協作者一份 append-only `<state_dir>/collab/<id>/events.jsonl`，每行 `{seq, event_id, ts_ms, type, task_id?, session_id?, data}`，`seq` 為該協作者內單調遞增的 u64；寫入後 `fsync`。daemon 重啟後由檔尾恢復 `seq`。
- 事件類型：`task_started`、`status`（owned session 的 `done`／`error`／`needs_you`／`exited`，分類沿用 `supervision::parent_notification_for_status_change` 與既有 idempotency key，確保同一轉換只記一次）、`delivery`、`message`、`result`、`task_closed`、`gap`。
- `collab.events { as, token, since: u64 | "acked", follow: bool }`：先重放 `seq > since` 的事件，`follow` 時接著推送即時事件（同一連線上以 `events.notification` 風格的 `collab.event` 通知）。`since` 早於保留範圍時先送一筆 `gap { from, to }`。
- `collab.ack { seq }` 記錄伺服器端游標，讓 `--since acked` 可用；消費者也可自行保存游標。
- 保留：每協作者最多 10 000 筆或 14 天，以先到者為準；壓縮以「寫新檔 + 原子 rename」完成。

### 結構化成果

- `wells result submit [--status done|blocked|failed] --summary <text> [--branch <b>] [--commit <sha>] [--test "<cmd>" --test-status pass|fail [--test-log <path>]]… [--artifact <path>]… [--blocker <text>]…`，只能由屬於某協作者任務的 session 呼叫（`WELLS_SESSION_ID`）。
- 驗證：summary ≤ 4000 字元；commit 為 7–40 位十六進位；artifact／test-log 路徑 canonicalize 後必須在任務 `cwd` 內且存在（只存路徑與大小、sha256，不複製內容）；欄位數量上限。daemon **不**代為執行測試或驗證 commit 存在；結果標示 `self_reported: true`，由協作者自行驗證。
- 寫入 `TaskRecord.last_result` 並發出 `result` 事件。

### Bridge 與 Hermes adapter

- `wells collab bridge --as <id> --sink <spec> [--since acked]` 是前景長駐的消費者行程（不在 daemon 內），讀事件、寫 sink、成功後 `collab.ack`。斷線時以指數退避重連並從已 ack 的序號續傳。
- 第一版 sink：
  - `stdout`（NDJSON，等同 `wells collab events --follow --json`）。
  - `file:<dir>`：每筆事件原子寫入 `<dir>/<seq:020>-<type>.json`（`0600`），並更新 `<dir>/cursor`；目錄必須由使用者指定且已存在。這是 **Hermes adapter 的預設**：Hermes 在自己的 turn 中（或使用者自行設定的 `hermes cron` 工作中）讀取。
- **Hermes webhook sink 不在第一版**（預留後續 feature F87，Decided (default, reviewable)）：Hermes gateway 的 webhook 平台（`gateway/platforms/webhook.py`，HMAC generic V2、預設 port 8644、路由由 `hermes webhook subscribe` 建立）與 `api_server` 的非同步 run 已在原始碼中確認存在，但簽章格式、路由啟用與「POST 後確實開啟一個 agent turn」尚未在本機端到端驗證，且需要新增 HTTP client 依賴。待手動驗證紀錄完成後另開 ADR。
- Wells 永不執行 `hermes` 指令、不修改 Hermes 設定、不讀 Hermes 憑證。

### 實作決定（2026-12-27，F85）

- 介面以 `docs/plan/F84-F86-interfaces.md` 凍結版為準；`collab.dispatch` 不接受 `args`／`env`／`command`。
- `dispatch` 的首則訊息是 agent 的啟動參數，不經 PTY，因此停在 `accepted` 並附原因，直到 worker 回覆才轉 `replied`，不標為 `typed`。
- `session.deliver` 回報 `sent` 但帶有未送出原因時記為 `timed_out`，不記為 `typed`。
- `collab.send` 的即時結果由回應帶回；只有之後的轉換才寫 `delivery` 事件。`client_msg_id` 以任務為範圍去重，`blocked_refused` 與 `cancelled` 可用同一 id 重試。
- daemon 重啟時未定案的訊息轉為 `timed_out`（結果未知）；已不存在的 session 補記一筆 `exited`。
- 狀態事件只記任務本身的 session，不含子孫。已關閉的任務保留 14 天。
- `gap` 檔名以 `to_seq` 編號，避免多筆 `gap` 互相覆寫。
- 游標與跟隨在 CLI 以長輪詢實作（每次新連線），RPC 的 `follow` 串流另行提供。
- euid 檢查只套用於 `collab.*`。
- `forwarded` 目前一律為空：凍結的 RPC 沒有讓 bridge 回報 sink 的方法。

## Consequences

- **Positive**：外部 agent 擁有明確身分、只能碰自己的任務；斷線不漏事件且可續傳；投遞狀態可區分排隊、打進 PTY、已回覆；成果結構化便於審查；第一版完全不依賴未驗證的 Hermes 收件機制。
- **Trade-offs / Risks**：
  - 新增一組 JSON-RPC 方法與持久化格式（`schema_version: 1`），OpenRPC schema 與版本握手需更新。
  - Token 與反冒充只能對抗誤用與 agent 混淆，不能對抗刻意的同 uid 行程；文件與 `wells collab register` 輸出都明示。
  - 檔案 sink 不會喚醒 Hermes：沒有活躍 turn 或使用者設定的 cron／webhook 時，事件只會等在佇列裡。這是刻意的誠實邊界。
  - 事件紀錄增加磁碟寫入；以保留上限與壓縮控制。
  - 只支援本機 daemon；遠端（`<machine>:<target>`）協作者不在範圍。
- **Verification**：
  - Unit：id／token／路徑規則；範圍判斷（owned、子孫、非 owned、已移除）；`MessageRecord` 狀態機合法與非法轉換；去重鍵；事件紀錄 append、`seq` 恢復、保留壓縮、`gap` 計算；`since`／`acked` 重放邊界；結果驗證（路徑逃逸、commit 格式、上限）；信封組裝含 `msg` 屬性與跳脫；`getpeereid`／pgid 判斷的純邏輯部分。
  - Integration（`TestSandbox`、假 agent、`wait_until`）：register → dispatch → worker 以 `wells send collab:` 回覆 → 狀態到 `replied`；斷線期間 worker `done`，重連以游標補到且只一次（以 `seq` 去重）；daemon 重啟後游標與事件仍在；`collab.send` 對非 owned session 被拒、對 `needs_you` 的 worker 回 `blocked_refused` 且 PTY 零位元組；從受管 session 內呼叫 `collab.*` 被拒；`result submit` 產生 `result` 事件；`collab close` 後零孤兒；`file:` sink 寫出 `0600` 檔案並在中斷重啟後不重複寫已 ack 的事件。
