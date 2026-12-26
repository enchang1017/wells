# F86 — 薄型 Wells MCP 整合

- **Status**: `done`（**未經真實 Hermes 驗收**，手動步驟見「測試策略」）
- **Dependencies**: F84（`wells discover` 組裝函式、外部呼叫者契約、Hermes 參考檔）、F85（`collab.*` 協作者模型：範圍、派工、投遞狀態、事件游標）
- **ADR**: [ADR-0063](../docs/adr/ADR-0063-thin-mcp-stdio-server.md)

## 目標

讓 MCP client（第一個對象是 Hermes）以小而語意明確的工具使用 Wells：探索與狀態、派工、任務與成果、事件。MCP 層只是 F84／F85 核心的轉譯，不重做業務邏輯；預設唯讀，變更需明確開啟；不提供任意命令執行或權限提示代答；不自動安裝或修改 Hermes 設定；並清楚說明 MCP 無法在 Hermes 沒有活躍 turn 時喚醒它，與 F85 事件橋接如何互補。

## 範圍

### 指令
```
wells mcp serve --as friday                                # 唯讀工具
wells mcp serve --as friday --allow-mutate [--root <dir>]  # 加上變更工具；--root 只能縮小協作者的 allowed_roots
wells mcp print-config hermes --as friday --profile developer [--allow-mutate]
#   只印出建議：hermes -p developer mcp add wells -- /abs/path/wells mcp serve --as friday
```

### 工具
- 唯讀：`wells_discover`、`wells_tasks`、`wells_task`、`wells_read`（≤ 500 行）、`wells_events`（`since`、`limit ≤ 200`、`wait_ms ≤ 30000`）。
- 變更（需 `--allow-mutate`）：`wells_dispatch`、`wells_send`、`wells_ack`、`wells_close`（destructive）。
- 全部轉呼叫 `collab.*`；`structuredContent` 與 CLI `--json` 同形狀；annotations 標示 read-only／destructive／idempotent。
- `wells_dispatch` 必填 `name`、`cwd`、`agent`、`message`（`name` 對應 `CollabDispatchParams.name`）；`wells_tasks` 可帶 `include_closed`。
- 支援的 `protocolVersion`：`2025-11-25`、`2025-06-18`、`2024-11-05`。不含 `2025-03-26`（該版要求支援 JSON-RPC 批次，本 feature 拒絕批次）。
- 協定子集：`initialize`、`notifications/initialized`、`ping`、`tools/list`、`tools/call`、`notifications/cancelled`；其他方法 `-32601`。

### 文件
- F84 的 `references/hermes.md` 增加 MCP 段：何時用 MCP、何時用 CLI；`wells_events` 只在 turn 內有效；turn 之外靠 F85 bridge。
- `wells mcp serve --help` 與工具描述明寫「cannot wake Hermes」。

## 不在範圍內

- MCP resources、prompts、sampling、elicitation、subscriptions、logging、HTTP／SSE 傳輸、OAuth。
- MCP 2026-07-28（無 `initialize`，改用 `server/discover` 與逐請求 `_meta`）的雙世代支援：後續 feature。只支援新版的 client 目前無法連線。
- MCP Events 擴充（Hermes 有實驗性支援，見假設 M4），以及任何推送／喚醒機制（屬 F85 與其後續）。
- 執行 `hermes mcp add` 或修改 Hermes 設定；自動偵測 Hermes profile。
- 任意命令執行、`--keys`、`reply`、`allow_while_blocked` 等工具或參數。
- 在 daemon 內常駐 MCP 伺服器、開 TCP port。
- 新增 MCP SDK 依賴（理由見 ADR-0063）。

## 權限與安全邊界

- 繼承 F85：token、反冒充、owned 範圍、`cwd` 上限、`needs_you` 拒送全部由 daemon 強制；MCP 層再做一次前置檢查但不是唯一防線。
- 預設唯讀：未帶 `--allow-mutate` 時變更工具不出現在 `tools/list`，呼叫回 `-32601`。
- `--root` 取與協作者 `allowed_roots` 的交集，不能擴大。
- 工具輸入嚴格解析（`deny_unknown_fields`、長度與數量上限）；`agent` 為列舉值，排除 `shell`。
- stdout 只輸出協定訊息；錯誤訊息不包含 token 或檔案內容。
- 不讀 Hermes 任何檔案；`print-config` 只輸出文字。

## 驗收條件（可測試）

1. 唯讀模式 `tools/list` 只含 5 個唯讀工具；呼叫 `wells_dispatch` 回 `-32601`。
2. `initialize` 對支援的 `protocolVersion` 原樣回覆、對不支援者回覆我們最新支援版本；`capabilities` 只有 `tools`。
3. 變更模式：`wells_dispatch`（假 agent）→ `wells_send` → `wells_events` 取到該任務 `done` → `wells_close`，結束後零孤兒。
4. `cwd` 在 `--root` 交集之外、`agent=shell`、未知欄位、`limit`／`wait_ms` 超界 → 拒絕，daemon 未收到 spawn。
5. 對非 owned session 的 `wells_send`／`wells_read`／`wells_close` 回 `isError: true` 且內容為 `not_owned`。
6. daemon 未執行：`wells_discover` 回 `running: false`；其他工具回 `isError: true`，`structuredContent` 帶 `daemon.running: false`；不自動啟動 daemon。
7. `wells_events` 長輪詢在事件到達時提前返回；`notifications/cancelled` 可中止長輪詢。
8. stdout 每行皆可解析為 JSON-RPC 訊息（日誌只在 stderr）；stdin EOF 後行程在 1 s 內退出。
9. `print-config` 不寫任何檔案、不執行任何外部指令。

## 測試策略（AGENTS.md §3）

- **Unit（`wells-cli::mcp`，純記憶體）**：版本協商矩陣；`tools/list` 兩種模式；每個工具的 schema 與嚴格解析、上限；`--root` 交集；daemon 錯誤碼對應到 `isError` 或 JSON-RPC 錯誤；框架（換行分隔、批次拒絕、通知不回應）；取消處理；`print-config` 字串組裝（路徑含空白時的引號）。預估 50～70 個案例。
- **Integration（`crates/wells-cli/tests/mcp_cli.rs`，`TestSandbox`，3–6 條）**：harness 啟動 `wells mcp serve` 子行程並經 stdin／stdout 對話——**不使用任何真實 MCP client（包括 Hermes）**：
  1. 唯讀模式 initialize + tools/list + discover（驗收 1、2、6 的唯讀部分）。
  2. 變更模式完整流程與零孤兒（驗收 3、5）。
  3. 越界與嚴格解析（驗收 4）。
  4. 長輪詢與取消（驗收 7）。
  5. stdout 純淨與 EOF 退出（驗收 8）。
- 不執行真實 `hermes`／`claude`／`codex`；不碰真實 `~/.hermes`、`~/.claude`、`~/.config`、`~/Library`、Keychain、網路。
- **手動驗收（使用者同意後）**：使用者自行執行 `print-config` 印出的 `hermes -p <profile> mcp add …`，再以 `hermes -p <profile> mcp test wells` 探測；於 Hermes 對話中呼叫 `wells_discover`、唯讀工具；確認無誤後才考慮 `--allow-mutate`。結果記錄於本文件。

## MCP 與 F85 事件橋接的分工

| 情境 | 機制 | 能否喚醒 Hermes |
| :--- | :--- | :--- |
| Hermes 正在一個 turn 中，想派工或查狀態 | MCP 工具（本 feature）或 CLI | 不需要喚醒 |
| Hermes 在 turn 中等待結果 | `wells_events` 長輪詢（≤ 30 s，可重複呼叫） | 不需要喚醒 |
| worker 在 Hermes 沒有 turn 時完成 | F85 事件紀錄保存；`bridge --sink file:` 寫出；下次 turn（或使用者自設的 `hermes cron`）取件 | **否**（第一版） |
| 需要真正主動喚醒 | 未來的 Hermes webhook sink 或 MCP Events 擴充 | 待驗證後另開 feature |

## Hermes：已驗證事實 vs. 未驗證假設

### 已驗證（2026-12-27，本機唯讀；另見 F84 V1–V9、F85 V10–V15）
| # | 事實 | 來源 |
| :--- | :--- | :--- |
| V16 | Hermes 是 MCP client：`hermes mcp add <name> <url>` 或 `hermes mcp add <name> -- <cmd...>`；另有 `list/get/test/configure/enable/disable/login/logout` | `hermes mcp --help` |
| V17 | `--safe-mode` 會停用所有 MCP server；`hermes security` 稽核 MCP server 供應鏈 | `hermes --help` |
| V18 | Hermes 原始碼有實驗性 MCP Events client（opt-in `mcp_servers.<name>.events: true`），以 gateway webhook 路由接收投遞，`poll`／`push` 模式未實作 | `tools/mcp/events.py` 模組 docstring |
| V19 | Hermes 也可作為 ACP server（`hermes acp`），與本 feature 無關但說明它支援多種整合協定 | `hermes acp --help` |
| V20 | Hermes 依賴 `mcp==2.3.0`；連線時先送 `server/discover`，被拒絕後退回 `initialize`；單一工具呼叫預設逾時 300 s | `pyproject.toml`、`tools/mcp/connection.py`、`tools/mcp/models.py`（只讀原始碼，未實際連線） |

### 未驗證假設
| # | 假設 | 處理 |
| :--- | :--- | :--- |
| M1 | Hermes 的 MCP client 協商的 `protocolVersion` 在我們的支援清單內 | 原始碼顯示會退回 `initialize`（V20），實際協商版本仍待手動驗收；不在清單時調整清單並補 fixture |
| M2 | Hermes 會使用 `structuredContent`／annotations；若不使用，`content` 摘要仍足夠 | 手動驗收 |
| M3 | Hermes 對單一工具呼叫的逾時大於 30 s（長輪詢上限） | 原始碼預設 300 s（V20），使用者設定可能更短；手動驗收；不足時降低 `wait_ms` 上限 |
| M4 | MCP Events 擴充能在 turn 外喚醒 Hermes | 未驗證、未實作；需 gateway webhook，屬未來選項 |
| M5 | Hermes 在 Wells pane 內執行時，其 MCP 子行程屬於受管 session 的 process group，會被 F85 反冒充規則拒絕 | 未驗證；若成立，使用 F85 的 `wells collab register <id> --bind-session <wells-session>`（Decided (default, reviewable)）明確允許該 session |

## Definition of Done

- [x] ADR-0063 狀態改為 Accepted
- [x] `wells mcp serve`、`wells mcp print-config` 完成
- [x] 9 個工具與協定子集完成，唯讀／變更分離
- [x] `references/hermes.md` MCP 段與 doc_lint
- [x] 真實 daemon 端到端：dispatch（假 agent）→ send → events 取到 `done` → close 零孤兒（`mcp_cli.rs`，`TestSandbox`）
- [x] 使用 F84 的 `collect_discover_report` 與 F85 的 `collab::auth::load_auth`
- [x] 單元與整合測試通過；pre-commit（fmt、clippy、unit、integration）通過
- [x] 真實 Hermes MCP 手動驗收未完成前，本文件與回報明示「未經真實 Hermes 驗收」
