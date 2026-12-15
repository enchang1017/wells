# ADR-0021: 草稿保護與受控訊息投遞（F37）

- **Status**: Accepted
- **Date**: 2026-12-15
- **Related Features**: `F37`

## Context

在多 Agent 協作與自動化編排場景中，上層 Agent、腳本或排程工具需要向執行中的 PTY session 注入訊息或指令。然而直接透過 `session.send` 寫入 PTY stdin 存在四項高風險問題：

1. **破壞使用者輸入中的草稿與貼上串流**：當使用者正在透過 `wells attach` 或 `Wells.app` 鍵入指令、或進行 bracketed paste（`\x1b[200~` ... `\x1b[201~`）時，自動注入的位元組會直接夾雜在使用者草稿中，造成指令損毀或誤觸執行。
2. **誤自動確認 `Blocked`（Needs You）提示**：當 session 處於 `AgentState::Blocked` 等待人類審批時，若背景自動化訊息被寫入 PTY（例如 `"y"`、`"continue"` 或帶 `\r` 的文字），可能意外自動同意危險操作。
3. **並發注入與重複事件交錯**：多個自動化來源同時發送，或因重試／重複事件觸發同一個投遞請求時，缺乏 FIFO 佇列序列化與冪等去重（idempotency deduplication），會導致輸入交錯或重複執行。
4. **投遞結果不透明與無取消機制**：呼叫端無法區分訊息究竟已送出、排隊中、等待草稿逾時、被阻塞拒絕、重複略過或已取消，也無法在排隊期間主動取消尚未寫入的訊息。

## Decision

### 1. 新增專用 JSON-RPC 2.0 方法與 DTO（`crates/wells-protocol`）

保留既有 `session.send` 與 `session.quick_reply` 的完全向後相容，並新增兩個專用 RPC 方法（總方法數由 19 增至 21，同步更新 OpenRPC 1.3.2 schema）：

- **`session.deliver`**（`METHOD_SESSION_DELIVER`）
  - `SessionDeliverParams`：`target`、`text`、`no_enter`（預設 `false`）、`idempotency_key`（選填）、`timeout_ms`（選填；`0` 表示非阻塞排隊檢查）、`quiet_ms`（選填，草稿靜止窗口，預設 `1500` ms）、`allow_while_blocked`（預設 `false`）。
  - `SessionDeliverResult`：`session_id`、`delivery_id`、`status: DeliveryStatus`、`bytes_written`、`waited_ms`、`queued_depth`、`reason`。
  - `DeliveryStatus` 列舉：`sent` | `queued` | `timed_out` | `cancelled` | `blocked_refused` | `duplicate_ignored`。
- **`session.deliver_cancel`**（`METHOD_SESSION_DELIVER_CANCEL`）
  - `SessionDeliverCancelParams`：`target`、`delivery_id`（`None` 取消該 session 所有排隊中的投遞）。
  - `SessionDeliverCancelResult`：`session_id`、`cancelled`。

所有新結構欄位均採 `#[serde(default)]` 與向前相容設計，不修改既有 `SessionInfo` 或 `wells-app` 既有 struct literal。

### 2. 互動式草稿活動追蹤（`crates/wells-core/src/delivery.rs` + `session.rs`）

- 每個 `SessionEntry` 維護獨立的 `DraftActivity` 狀態機，凡經由互動通道 `SessionManager::write_raw_input`（來自 `wells attach` 或 `Wells.app`）寫入的原始位元組都會同步更新：
  - **Bracketed Paste 跨塊偵測**：以有限尾端比對器精準偵測 `\x1b[200~`（貼上開始）與 `\x1b[201~`（貼上結束），支援任意 1-byte 分塊邊界。在 `in_bracketed_paste == true` 期間，貼上內容中的 `\r`/`\n`/`Ctrl-C`/`Ctrl-U` 不會提前清除草稿，且草稿保持活躍直到貼上結束。
  - **未送出草稿追蹤**：在非貼上狀態下，可列印字元、UTF-8 多位元組輸入、編輯鍵（Backspace/Del/Tab/Ctrl-W/Ctrl-K/方向鍵等）將 `has_unsubmitted_draft = true` 並更新 `last_user_input_at`；忽略視窗焦點回報序列（`\x1b[I`、`\x1b[O`）以免誤判。收到 `\r`、`\n`、`\x03`（Ctrl-C）、`\x04`（Ctrl-D）、`\x15`（Ctrl-U）時清除 `has_unsubmitted_draft = false` 並立即喚醒排隊投遞。
  - **純函式判斷**：`is_user_typing_draft(activity, now, quiet_window)` 當 `in_bracketed_paste` 為真，或 `has_unsubmitted_draft` 且距離 `last_user_input_at` 未滿 `quiet_window` 時回傳 `true`。
  - **斷線防卡死保護**：當最後一個互動 client 斷線（`AttachClientGuard::drop` 使 `attached_clients` 降至 `0`）時，立即清除 `in_bracketed_paste` 並喚醒投遞佇列，防止貼上中途斷線造成永久阻塞。
- **嚴格鎖定順序不變量**：全程遵守 `delivery.inner` -> `entry.state` -> `entry.pty` 的全序鎖定且絕不跨 `.await` 持鎖，確保使用者按鍵寫入 PTY 與草稿狀態更新具原子順序（例如使用者按下 `\x15` 或 `\r` 必先完全寫入 PTY，排隊訊息才會緊接送出），零交錯亦零死鎖。

### 3. 受控 FIFO 投遞佇列、阻塞防誤確認與冪等去重

- **嚴格目標解析**：沿用 F35 `TargetLookupPolicy::LiveOnly` 解析目標（支援短位址 `t1`、`local:t1`、名稱、ID 與唯一前綴），已結束或模糊目標一律拒絕，絕不誤送。
- **阻塞狀態不自動確認**：當 `session.status.state == AgentState::Blocked` 且 `!allow_while_blocked` 時，無論立即送出或佇列 flush 前二次檢查，一律立即回傳 `DeliveryStatus::BlockedRefused`（`bytes_written: 0`），絕不寫入任何位元組；人類審批仍經由顯式 `session.quick_reply`（`wells reply`）或顯式覆寫進行。
- **有界冪等去重（Idempotency Key）**：每個 session 維護有界環狀紀錄（上限 `256` 筆已送出 key）並同時比對佇列中尚未送出的 key；重複請求立即回傳 `DeliveryStatus::DuplicateIgnored`（`bytes_written: 0`）。因逾時、取消或阻塞拒絕而未實際寫入的請求不記入已送出清單，允許後續安全重試。
- **事件驅動 FIFO 排程與取消**：
  - 使用者未輸入草稿且佇列為空時立即寫入 PTY 並回傳 `Sent`。
  - 使用者輸入草稿中或前方已有排隊項目時，依 FIFO 排入並啟動輕量單一 session 背景 flush task（佇列清空即自動結束，零輪詢、零常駐閒置 task）。
  - `timeout_ms == Some(0)` 時採非阻塞模式：若需延後則保留於背景佇列並立即回傳 `Queued` 與 `delivery_id`，供後續自動 flush 或 `session.deliver_cancel` 取消。
  - `timeout_ms > 0`（或預設 `30_000` ms）時等待送出；若逾時則自佇列移除並回傳 `TimedOut`（`bytes_written: 0`）。
  - 呼叫 `session.deliver_cancel` 或 session 結束／被終止時，所有對應排隊項目立刻移除並回傳 `Cancelled`（`bytes_written: 0`）。

### 4. CLI 介面（`crates/wells-cli`）

- `wells deliver <target> <text> [--no-enter] [--timeout-ms <ms>] [--quiet-ms <ms>] [--idempotency-key <key>] [--allow-while-blocked] [--json]`
- `wells deliver-cancel <target> [--delivery-id <id>] [--json]`
- 皆透過 `machine::run_routed_client_command` 路由，支援短位址（`t1`）、`local:t1` 與遠端 `<machine>:<target>`。
- 退出碼：`sent` / `queued` / `duplicate_ignored` 回傳 `0`；`timed_out` 回傳標準逾時碼 `124`；`blocked_refused` / `cancelled` 回傳 `1`（`--json` 下仍完整輸出結構化結果）。

## Consequences

- **Positive**:
  - 自動化訊息不再破壞使用者草稿或貼上串流，且完全杜絕誤自動確認 `Blocked` 提示。
  - 明確結構化回報 `sent` / `queued` / `timed_out` / `cancelled` / `blocked_refused` / `duplicate_ignored`，並以嚴格 FIFO 與冪等 key 解決並發與重複事件問題。
  - 與既有 `session.send`、`session.quick_reply` 及 `wells-app` 100% 相容。
- **Trade-offs**:
  - 草稿偵測採終端輸入流層級啟發式（不依賴特定 shell 外掛），極少數全螢幕 TUI 應用內按下非換行提交快捷鍵時會等待 `quiet_ms`（預設 `1500ms`）才自動 flush；呼叫端可依場景覆寫 `--quiet-ms`。
- **Verification**:
  - Unit tests（`crates/wells-core/src/delivery.rs`、`crates/wells-protocol`）：`DraftActivity` 狀態機（含 1-byte bracketed paste 拆塊、焦點事件忽略、提交鍵清除、斷線防卡死）、去重、阻塞拒絕、FIFO 並發順序、逾時、顯式取消與非阻塞排隊。
  - Integration tests（`crates/wells-cli/tests/delivery_cli.rs` + `TestSandbox`）：草稿輸入延後與提交立即 flush、輸入／貼上中逾時零洩漏、`Blocked` 拒絕不自動確認、並發排隊＋冪等去重＋取消＋斷線清理。
