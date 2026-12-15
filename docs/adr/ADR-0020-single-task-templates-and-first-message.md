# ADR-0020: 單一工作範本（個人與專案）與首次訊息投遞策略（F36）

- **Status**: Accepted
- **Date**: 2026-12-14
- **Related Features**: `F36`

## Context

`wells` 已有跨 Agent 團隊配方（Team Recipe，`~/.config/wells/teams/<recipe>.json`，ADR-0011），適用於同時啟動多角色協作團隊。但在日常單一工作場景（例如程式碼審查、重構助手、問題排查或專案專屬任務）中，使用者與上層 Agent 仍缺乏：

1. **單一工作範本（Single-Task Agent Templates）**：能區分個人層級與專案層級，以輕量易寫的 Markdown Frontmatter（或 JSON）定義預設 Agent、命令、參數、標籤與預設系統提示詞，並支援列舉（`ls`）與不啟動 session 的乾跑預覽（`show`）。
2. **確定性的首次訊息投遞（First-Message Delivery）**：不同 Coding Agent CLI 對首次任務的接收方式不同：
   - 部分 CLI（如 Claude Code）直接接受啟動位置參數（positional argument），在啟動當下即帶入任務最為可靠，零啟動競態（zero boot-race）。
   - 部分互動式 CLI 或自訂腳本需待啟動就緒（透過 OSC 7501 狀態或終端畫面就緒樣式）後再透過 `session.send` 寫入 PTY stdin。
   - 若就緒等待逾時、子行程提早結束或寫入失敗，系統必須**嚴格禁止自動重試／重送**，避免重複下達破壞性指令，並以可檢視的結構化結果回報與記錄於 session 標籤中。

## Decision

### 1. 範本作用域與優先順序（`crates/wells-core/src/templates.rs`）

- 定義兩個範本目錄，採確定性覆蓋順序（**專案範本優先於個人範本**）：
  1. **專案範本（Project）**：`<cwd>/.wells/templates/<name>.md` 與 `<name>.json`
  2. **個人範本（Personal）**：`$WELLS_TEMPLATES_DIR`（若設定且非空，供隔離測試使用）或 `~/.config/wells/templates/<name>.md` 與 `<name>.json`
- 同一作用域內若同時存在 `.md` 與 `.json`，以 `.md` 優先。
- `discover_templates(cwd, personal_dir)` 回傳排序後的 `Vec<TemplateSummary>`，標註每個範本的 `scope`（`project` / `personal`）以及 `shadows_personal`（專案範本是否覆蓋同名個人範本）。
- 嚴格名稱驗證（`validate_template_name`）：僅允許 `[A-Za-z0-9._-]`（長度 1..=128），禁止以 `.` 開頭、禁止 `..` 及路徑分隔符，杜絕路徑穿越攻擊。

### 2. 零新增依賴之 Markdown Frontmatter 與 JSON 格式

- 支援 Markdown-with-Frontmatter（`---` ... `---`）與 JSON 兩種格式，不新增外部 YAML/regex crate 依賴。
- 支援欄位：`name`、`description`、`agent`、`command`（單字串或陣列）、`args`（字串陣列）、`cwd`、`labels`（`key=value` 映射，套用既有的 `validate_labels` 規則）、`first_message_mode`（`arg` | `stdin`，預設 `arg`）、`ready_timeout_ms`（預設 `10000`）、`ready_pattern`。
- Frontmatter 下方的正文為範本提示詞；若執行時提供 `<task>`，則組合為 `<trimmed body>\n\n<trimmed task>`（任一為空則僅保留非空部分）。
- `render_template_preview` 提供純函式預覽，不啟動任何行程即產出解析後的 `agent_kind`、完整 `command` argv、合併後 `labels`（必含 `wells.template=<name>`）、`first_message_mode` 與 `composed_message`。

### 3. 首次訊息投遞契約與不重送保證

- 明確區分兩種投遞模式（`FirstMessageMode`）：
  - **`arg`（啟動參數模式）**：若組合後的首次訊息非空，直接作為最終位置參數附掛於 `SessionSpawnParams.command`，結果為 `FirstMessageStatus::PassedAsArg`（無訊息時為 `NotRequested`）。
  - **`stdin`（就緒後投遞模式）**：
    1. 於呼叫 `session.spawn` **之前**先建立 `events.subscribe` 事件流，消除啟動瞬間就緒事件的競態窗口。
    2. 在 `ready_timeout_ms` 截止時間內等待以下任一就緒訊號：
       - 該 session 發出 `DaemonEvent::SessionStatusChanged` 且狀態為 `idle`、`working` 或 `blocked`（不包含 spawn 初始預設狀態，避免無聲行程誤判就緒）。
       - 若範本設有 `ready_pattern`，則同步比對 VT100 畫面輸出（純函式零依賴比對器，支援子字串、行首尾 `^`/`$`、`|` 分支及 `.*`/`.+`）。
    3. 若期間收到 `DaemonEvent::SessionExited`，立即回傳 `SessionExitedBeforeReady`。
    4. 就緒後透過 `session.send` 寫入**恰好一次**；成功回傳 `SentAfterReady`，失敗回傳 `SendFailed`；逾時回傳 `TimedOut`。
    5. **絕不重試、絕不重送**：無論逾時、提前結束或寫入失敗，皆不再發送第二次訊息。
- 結構化可查詢記錄：
  - `wells template run --json` 回傳 `{ template, session, first_message: FirstMessageOutcome }`。
  - 同時透過 F35 標籤機制將 `wells.template`、`wells.first_message.mode`、`wells.first_message.status`（及失敗時的 `wells.first_message.detail`）寫入 session labels，讓事後 `wells ls --label`、`wells logs` 與上層 Agent 皆可查詢投遞結果。
  - 逾時時 CLI 回傳標準逾時退出碼 `124`，其餘首次訊息投遞失敗回傳非零退出碼 `1`，同時仍輸出完整 JSON 供呼叫端檢查 session ID。

### 4. CLI 介面（`crates/wells-cli/src/templates.rs`）

- `wells template ls [--cwd <dir>] [--json]`
- `wells template show <name> [--task <text>] [--cwd <dir>] [--json]`
- `wells template run <name> [TASK] [--bg] [--name <session_name>] [--cwd <dir>] [--label K=V]... [--mode arg|stdin] [--ready-timeout-ms <ms>] [--json]`

## Consequences

- **Positive**:
  - 補齊單一工作範本與個人／專案覆蓋層級，零額外外部依賴、不破壞既有 JSON-RPC / OpenRPC 協議相容性。
  - 明確區分啟動參數與就緒後投遞，避免 boot-race 與失敗重送風險，並與 F35 標籤系統無縫整合。
- **Trade-offs**:
  - 內建輕量 YAML 子集與就緒樣式比對器聚焦於範本實際所需語法，若未來需要完整 YAML anchor 或複雜 PCRE 正規式，可在不變更公開資料結構的前提下替換解析實作。
- **Verification**:
  - Unit tests（`crates/wells-core/src/templates.rs`）：Frontmatter 與 JSON 解析、錯誤格式與路徑穿越拒絕、專案覆蓋個人偵測、`render_template_preview` 與 `matches_ready_pattern` 全邊界案例。
  - Integration tests（`crates/wells-cli/tests/templates_cli.rs` + `TestSandbox`）：`template ls/show` 作用域覆蓋、`arg` 模式參數傳遞、`stdin` 模式就緒後單次投遞、`stdin` 模式逾時失敗（`sent: false`, `timed_out`, 零重送, JSON 與 session labels 可查）。
