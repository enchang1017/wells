# ADR-0022: 父子工作監督、可驗證中斷與草稿安全父工作通知（F38）

- **Status**: Accepted
- **Date**: 2026-12-15
- **Related Features**: `F38`

## Context

在多 Agent 協作與自動化編排中，父層 Agent（或編排腳本）經常需要同時啟動多個子工作（child sessions，透過 `parent_session_id` / `$WELLS_SESSION_ID` 關聯或顯式目標集合），並監督它們的執行生命週期。既有的 `session.wait` 僅支援單一 session 狀態等待，無法滿足以下核心需求：

1. **多子工作集合監督與輸出條件觸發**：需要同時監看一組子工作（顯式目標清單或某父工作下的全部子工作），支援 `--all` / `--any` 完成語意、精確收集每個子工作的結束碼與訊號，並支援監看終端輸出條件（子字串或正規表示式）於匹配當下立即回報來源子工作與匹配內容。
2. **限時回報與明確退出碼**：長時間執行的子工作在等待期間需要週期性結構化進度回報（`report_interval_ms`）與硬性逾時上限（`timeout_ms`），且 CLI 需以決定性結束碼區分全部成功（`0`）、子工作失敗（`1`）、子工作等待人工處理（`2`）、輸出條件命中（`3`）、逾時（`124`）與中斷取消（`130`）。
3. **可驗證的中斷結果**：當監督逾時觸發終止（`interrupt_on_timeout`）、外部呼叫取消（`session.supervise_cancel`）或 CLI 收到 `SIGINT` 時，不能僅送出訊號後靜默返回；必須透過 `killpg`（`SIGTERM` -> grace -> `SIGKILL`）確保零孤兒進程，並回傳逐一子工作的可驗證終止結果（`verified_terminated`、`process_group_alive`、`action`、`exit_code`、`signal`）。
4. **可關閉且不干擾草稿的父工作通知**：子工作結束或進入 `Blocked`（Needs You / 等待人工處理）時，應可自動通知父工作，但必須允許隨時關閉；開啟時亦不得直接寫入原始 PTY stdin，而必須全數經由 F37 的草稿保護投遞管線（`session.deliver`、`allow_while_blocked: false`、冪等去重），確保使用者於父工作輸入草稿、貼上中，或父工作本身處於 `Blocked` 狀態時，絕不被干擾或誤自動確認。

## Decision

### 1. 新增專用 JSON-RPC 2.0 方法與 DTO（`crates/wells-protocol`）

不修改既有 `SessionInfo`、`SessionSpawnParams` 或 `crates/wells-app/` 的任何結構體字面量，僅採純增量方式新增 3 個專用 RPC 方法（總方法數由 21 增至 24，並同步更新 OpenRPC 1.3.2 schema）：

- **`session.supervise`**（`METHOD_SESSION_SUPERVISE`）
  - `SessionSuperviseParams`：`supervision_id`（選填，省略時自動配置 `sup-N`）、`targets`（顯式子目標清單，支援短位址 `t1`、`local:t1`、名稱、ID 與唯一前綴）、`parent`（父工作目標；當 `targets` 為空時自動展開該父工作下全部子工作）、`mode: SuperviseMode`（`all` | `any`，預設 `all`）、`states: Vec<WaitCondition>`（預設 `[Exited, Blocked]`）、`output_match: Option<OutputCondition>`（`pattern`、`regex`、`raw`）、`timeout_ms`、`report_interval_ms`、`interrupt_on_timeout`、`interrupt_grace_ms`、`force_interrupt`、`notify_parent: Option<bool>`（選填；提供時於監督啟動前同步設定父工作通知開關）。
  - `SessionSuperviseResult`：`supervision_id`、`status: SuperviseStatus`（`completed` | `failed` | `needs_you` | `output_matched` | `timed_out` | `interrupted`）、`mode`、`parent_session_id`、`elapsed_ms`、`trigger_session_id`、`output_match: Option<OutputMatchResult>`、`children: Vec<ChildJobStatus>`（含精確 `exit_code`、`signal`、`matched_condition`、`completed`、`failed`、`needs_you`、`last_line`）、`reports: Vec<SuperviseProgressReport>`、`interrupt: Option<InterruptReport>`、`reason`。
- **`session.supervise_cancel`**（`METHOD_SESSION_SUPERVISE_CANCEL`）
  - `SessionSuperviseCancelParams`：`supervision_id`（`None` 取消全部活躍監督）、`interrupt_children`（預設 `false`）、`grace_ms`、`force`。
  - `SessionSuperviseCancelResult`：`cancelled_ids`、`cancelled_count`、`interrupt: Option<InterruptReport>`。
- **`session.parent_notify`**（`METHOD_SESSION_PARENT_NOTIFY`）
  - `SessionParentNotifyParams`：`target`、`enabled: Option<bool>`（`None` 表示僅查詢目前狀態）、`quiet_ms: Option<u64>`（選填，覆寫父工作草稿靜止窗口）。
  - `SessionParentNotifyResult`：`session_id`、`enabled`、`quiet_ms`。

### 2. 事件驅動監督引擎與可驗證中斷（`crates/wells-core/src/supervision.rs` + `session.rs`）

- **零 TOCTOU 訂閱順序**：在解析並讀取任何子工作初始狀態與畫面之前，先訂閱 daemon 事件匯流排（`subscribe_events()`）與各受監看子工作的 live PTY 輸出廣播（`entry.output_tx.subscribe()`），徹底消除快速子程序在訂閱前結束或輸出已落盤的競態。
- **輸出條件比對（支援子字串與正規表示式）**：採用 `regex` crate（已於 workspace 依賴鎖定）編譯 `regex == true` 規則；非法正規表示式立即回傳 `-32602` (`INVALID_PARAMS`)。評估優先序為：`output_match` -> `Blocked` (`NeedsYou`) -> `All`/`Any` 完成聚合，確保快速印出匹配行後立即結束的子程序仍優先被識別為 `output_matched`。
- **可驗證中斷（`InterruptReport`）**：當逾時且 `interrupt_on_timeout == true`，或 `session.supervise_cancel` 帶 `interrupt_children == true` 時，統一呼叫 `terminate_entry(&entry, grace_ms, force)` 透過 `killpg(-pgid, SIGTERM)` -> 寬限 -> `SIGKILL` 終止仍執行中的子工作，並於回收後即時檢查 `entry.is_exited() && !is_process_group_alive(entry.pgid)`，填入 `ChildInterruptResult` 與總結欄位 `all_terminated`。取消協調由 `supervise_cancel` 執行中斷並將同一份 `InterruptReport` 傳遞給等待中的 `session.supervise`，避免雙重發訊與競態。
- **活躍監督登錄表與 RAII 清理**：`SessionManager` 維護活躍監督表（`supervision_id -> ActiveSupervision`），並以 RAII Guard 確保監督完成、逾時或連線斷開時自動移除紀錄。

### 3. 父工作通知派發器與草稿安全整合（整合 F37）

- 每個 `SessionEntry` 維護 `parent_notify_enabled: bool`（預設 `true`，可透過 `session.parent_notify` 或 `session.supervise` 的 `notify_parent` 隨時關閉／開啟）及 `parent_notify_quiet_ms: u64`（預設沿用 `DEFAULT_DELIVERY_QUIET_MS = 1500ms`）。
- `DaemonServer::run` 啟動輕量級背景任務 `ParentNotificationDispatcher`，訂閱 `DaemonEvent`：
  - 監聽具 `parent_session_id` 的子工作之 `SessionExited` 與轉入 `AgentState::Blocked` 的 `SessionStatusChanged`。
  - 若父工作不存在、已結束或 `parent_notify_enabled == false`，完全略過（零位元組寫入、零排隊）。
  - 若開啟，經由純函式產生單行控制字元安全摘要與決定性冪等鍵（`parent-notify:exit:<child_id>` / `parent-notify:blocked:<child_id>:<since_or_ts>`），呼叫 **`SessionManager::deliver`**（`timeout_ms: Some(0)` 非阻塞排隊、`allow_while_blocked: false`、`quiet_ms: Some(parent_quiet_ms)`）。
  - 結果保證：
    1. 使用者在父工作打字或 bracketed paste 期間，通知安全排隊不干擾草稿，待草稿送出／清除或靜止窗口期滿後自動投遞；
    2. 父工作自身處於 `Blocked` 狀態時，F37 立刻以 `BlockedRefused` 拒絕，絕不誤自動確認；
    3. 冪等鍵防止重複子事件重送。

### 4. CLI 介面與決定性退出碼（`crates/wells-cli`）

- `wells supervise [TARGETS]... [--parent <TARGET>] [--any] [--state <STATE>...] [--match <TEXT> | --match-regex <REGEX>] [--raw] [--timeout-ms <MS>] [--report-interval-ms <MS>] [--interrupt-on-timeout] [--interrupt-grace-ms <MS>] [--force-interrupt] [--no-interrupt-on-cancel] [--notify-parent | --no-notify-parent] [--id <ID>] [--json]`
  - 未指定 `TARGETS` 與 `--parent` 時自動以 `$WELLS_SESSION_ID` 作為父工作。
  - 監聽 `SIGINT`：收到中斷時呼叫 `session.supervise_cancel` 取得可驗證中斷報告、輸出結果並以 `130` 退出。
  - 決定性結束碼：
    - `0`：`completed`（受監看子工作全部正常完成、結束碼皆為 `0`）
    - `1`：`failed`（至少一個完成子工作非零結束碼、訊號終止或 `error`）
    - `2`：`needs_you`（子工作進入 `blocked` 等待人工處理）
    - `3`：`output_matched`（命中輸出條件）
    - `124`：`timed_out`（逾時）
    - `130`：`interrupted`（取消／`SIGINT` 中斷）
- `wells supervise-cancel [--id <ID>] [--interrupt] [--grace-ms <MS>] [--force] [--json]`
- `wells parent-notify [TARGET] [--on | --off] [--quiet-ms <MS>] [--json]`（省略 `TARGET` 時預設使用 `$WELLS_SESSION_ID`）。

## Consequences

- **Positive**:
  - 父層 Agent 與腳本具備完整的多子工作監督、輸出條件等待、限時進度回報、決定性結束碼與零孤兒可驗證中斷能力。
  - 父工作通知 100% 複用 F37 草稿保護與 `Blocked` 防護管線，天然免疫草稿污染與誤自動確認，並可一鍵關閉。
  - 完全增量設計，零修改既有 `SessionInfo` / `SessionSpawnParams` 與 `crates/wells-app/`。
- **Trade-offs**:
  - 預設開啟父工作通知（僅針對具有 `parent_session_id` 的子工作於 `Exited` 或進入 `Blocked` 時觸發）；不需要自動通知的父工作可透過 `wells parent-notify --off` 或 `wells supervise --no-notify-parent` 關閉。
- **Verification**:
  - Unit tests（`crates/wells-protocol`、`crates/wells-core/src/supervision.rs`、`crates/wells-cli/src/supervision.rs`）：目標解析與去重、`all`/`any` 聚合、輸出條件子字串與正規表示式（含非法 regex 錯誤分支）、結束碼分類、中斷報告彙整、父工作通知格式化與冪等鍵、OpenRPC schema 完整性。
  - Integration tests（`crates/wells-cli/tests/supervision_cli.rs` + `TestSandbox`）：多子工作 PTY `--all`/`--any` 精確結束碼（含非零失敗）、真實 PTY 輸出條件匹配與 `NeedsYou` 觸發、限時回報＋逾時 `124`＋`killpg` 可驗證中斷、顯式取消/`SIGINT` 中斷 `130`、父工作通知開啟時草稿保護與 `Blocked` 防誤確認、父工作通知關閉時零位元組注入。
