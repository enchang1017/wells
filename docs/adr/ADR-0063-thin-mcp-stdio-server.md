# ADR-0063: 薄型 Wells MCP 伺服器：`wells mcp serve` stdio、只轉呼叫 `collab.*`、唯讀與變更分離、不引入 MCP SDK（F86，延伸 ADR-0061、ADR-0062）

- **Status**: Accepted
- **Date**: 2026-12-27
- **Related Features**: `F86`（建立在 ADR-0061 的外部呼叫者契約與 ADR-0062 的協作者模型之上）

## Context

Hermes 是 MCP client：`hermes mcp --help` 列出 `add/remove/list/get/test/configure/enable/disable`，用法 `hermes mcp add <name> <url>` 或 `hermes mcp add <name> -- <cmd...>`（stdio）。讓 Hermes 用 MCP 工具操作 Wells，比在 turn 裡組 shell 指令更穩定、參數有 schema、權限可在工具層分開。

限制與要求：

1. **不得重做業務邏輯**：派工、範圍、去重、投遞狀態、事件游標都已在 F85 的 `collab.*` 中；MCP 層只能是轉譯。
2. **不得提供任意命令執行或代答權限提示**；唯讀與變更必須分開；工作目錄必須有上限。
3. **不得自動安裝／啟用 MCP 或修改 Hermes 設定**。
4. **MCP 無法在 Hermes 沒有活躍 turn 時喚醒它**：MCP 工具呼叫只發生在 client 的 turn 內。Hermes 原始碼另有實驗性的 MCP Events 擴充（`tools/mcp/events.py`：opt-in `mcp_servers.<name>.events: true`，以 gateway webhook 路由接收，`poll`／`push` 模式未實作），尚未驗證，也依賴 gateway webhook。
5. **外部核心依賴需理由**：目前 workspace 依賴為 `serde`、`serde_json`、`tokio`、`clap` 等，沒有 MCP SDK；`wells-protocol` 已有 JSON-RPC 2.0 型別。

## Options Considered

1. **採用 MCP Rust SDK（如 `rmcp`）**：優點：完整協定、型別、未來支援 HTTP 傳輸與 resources。缺點：新增依賴樹（含 schema 產生與巨集），版本變動頻繁，Rust 2024／零警告政策下的維護成本；而本 feature 只用到 tools 子集。
2. **HTTP（Streamable HTTP）傳輸、常駐於 daemon**：優點：一個伺服器服務多個 client。缺點：要開 TCP port 與做認證，擴大攻擊面；daemon 承擔 MCP 生命週期；違反「薄」的要求。
3. **在 `wells-cli` 內以 stdio 實作 MCP tools 子集，自行處理 JSON-RPC 框架，所有工具轉呼叫 daemon 的 `collab.*`（採用）**。

## Decision

### 傳輸與位置

- 指令：`wells mcp serve --as <collaborator> [--allow-mutate] [--root <dir>]…`。由 MCP client 以子行程啟動；stdin／stdout 為換行分隔的 JSON-RPC 2.0（MCP stdio 傳輸），**stdout 只輸出協定訊息**，日誌一律寫 stderr。
- 程式放在 `crates/wells-cli/src/mcp/`（`protocol.rs` 框架與協商、`tools.rs` 工具定義與參數驗證、`serve.rs` 迴圈）。不新增 crate、不進 daemon；每個工具呼叫經 `wells-core::client` 送 `collab.*` RPC。
- 不自動啟動 daemon：daemon 未執行時，`wells_discover` 回傳 `daemon.running: false`，其他工具回傳工具錯誤（`isError: true`，`structuredContent` 帶 `daemon.running: false`）並提示使用者啟動 Wells。

### 協定子集（自行實作，不引入 SDK）

- 支援：`initialize`（協商 `protocolVersion`：client 要求的版本若在支援清單內即採用，否則回覆我們支援的最新版；`capabilities` 只宣告 `tools`，`listChanged: false`）、`notifications/initialized`、`ping`、`tools/list`、`tools/call`、`notifications/cancelled`（取消進行中的長輪詢）。
- 不支援：resources、prompts、sampling、elicitation、logging、subscriptions、HTTP 傳輸、OAuth；收到時回 `-32601 Method not found`。
- 支援 `2025-11-25`、`2025-06-18`、`2024-11-05`；不支援 `2025-03-26`（該版要求批次）。MCP 2026-07-28 移除 `initialize`，改以 `server/discover` 與逐請求 `_meta` 協商；雙世代支援留待後續，目前對 `server/discover` 回 `-32601`，讓同時支援新舊版的 client 退回 `initialize`。
- 取消：進行中的唯讀呼叫會中止；變更呼叫已送出後不中止，只不再回覆，避免結果不明。
- 參數驗證失敗回 `isError: true`（`invalid_arguments`），讓模型可自行修正。
- 支援的 `protocolVersion` 清單與 JSON 形狀以 fixture 測試鎖定；若日後需要 resources／訂閱／HTTP，另開 ADR 重新評估改用 SDK。

### 工具（小而語意明確）

| 工具 | 類型 | 對應 | 說明 |
| :--- | :--- | :--- | :--- |
| `wells_discover` | 唯讀 | `wells discover` 的同一組裝函式 | CLI／daemon／版本／可用 agent |
| `wells_tasks` | 唯讀 | `collab.task_list` | 只列此協作者的任務 |
| `wells_task` | 唯讀 | `collab.task_get` | 狀態、`last_result`、訊息投遞狀態 |
| `wells_read` | 唯讀 | `collab.read` | owned 任務輸出，行數上限 500 |
| `wells_events` | 唯讀 | `collab.events`（非跟隨） | `since`（seq 或 `acked`）、`limit ≤ 200`、`wait_ms ≤ 30000` 長輪詢 |
| `wells_dispatch` | 變更 | `collab.dispatch` | `name`、`cwd`、`agent`（列舉 adapter，排除 `shell`）、`message`、`client_task_id` |
| `wells_send` | 變更 | `collab.send` | owned 任務、`text`、`client_msg_id` |
| `wells_ack` | 變更 | `collab.ack` | 推進伺服器端游標 |
| `wells_close` | 變更（destructive） | `collab.close` | owned 任務 |

- 未帶 `--allow-mutate` 時，`tools/list` 只列唯讀工具，呼叫變更工具回 `-32601`。工具 annotations 設 `readOnlyHint`／`destructiveHint`／`idempotentHint`。
- `--root` 只能**縮小** F85 註冊的 `allowed_roots`（交集），不能擴大；`cwd` 在 MCP 層先檢查，daemon 再強制一次。
- 沒有 `exec`、`shell`、`keys`、`reply`／`quick_reply`、`allow_while_blocked` 類工具或參數；工具輸入以 JSON Schema 宣告並在 Rust 端以 serde 嚴格解析（`deny_unknown_fields`）。
- 工具結果：`content` 放一段人讀摘要，`structuredContent` 放與 CLI `--json` 相同的物件。

### 與 F85 事件橋接的分工

- MCP 是 **pull**：只在 Hermes 的 turn 內，透過 `wells_events`（可長輪詢最多 30 s）取件。
- 喚醒（turn 之外）由 F85 負責：`wells collab bridge` 的 file sink（第一版）、未來經驗證的 Hermes webhook sink。工具描述與文件明寫「This tool cannot wake Hermes; it returns events only when called inside an active turn.」
- Hermes 的 MCP Events 擴充（實驗性、經 webhook 投遞）列為未來選項，不在本 ADR 實作。

### 安裝

- Wells 永不執行 `hermes mcp add`、不寫 Hermes `config.yaml`。`wells mcp print-config hermes --as <id> [--profile <p>] [--allow-mutate]` 只**印出**建議指令（例如 `hermes -p developer mcp add wells -- /Users/me/.local/bin/wells mcp serve --as friday`）與唯讀／變更模式的說明，由使用者決定是否執行。

## Consequences

- **Positive**：零業務邏輯重複（範圍、去重、狀態全在 daemon）；無新外部依賴；stdio 不開 port；預設唯讀，變更需明確旗標；與 CLI `--json` 同形狀，方便測試與除錯。
- **Trade-offs / Risks**：
  - 自行實作協定子集需追蹤 MCP 版本演進；以支援清單與 fixture 控制，必要時改用 SDK（另開 ADR）。
  - Hermes MCP client 與我們協商的版本、是否送出 `notifications/initialized`、對 `structuredContent` 與 annotations 的處理均未驗證（見 F86 假設）。
  - 每次工具呼叫建立一條 socket 連線；長輪詢佔用一條連線最多 30 s，可接受。
- **Verification**：
  - Unit：`initialize` 版本協商（支援、不支援、缺欄位）、`tools/list` 在唯讀／變更模式的內容、每個工具的參數 schema 與嚴格解析（未知欄位、超界 `limit`／`wait_ms`、`agent=shell`）、`--root` 交集、錯誤對應（daemon 錯誤碼 → `isError` 結果 vs JSON-RPC 錯誤）、stdout 只含協定訊息的框架邏輯、取消處理。
  - Integration（`TestSandbox`）：以 harness 啟動 `wells mcp serve` 子行程、經 stdin／stdout 對話（不使用任何真實 MCP client）：唯讀模式看不到變更工具；變更模式 dispatch（假 agent）→ send → events 取到 `done` → close 零孤兒；`cwd` 越界被拒；daemon 未執行時唯讀工具回 `running: false`；`wells_events` 長輪詢在事件到達時提前返回；stdin 關閉後行程乾淨退出。
