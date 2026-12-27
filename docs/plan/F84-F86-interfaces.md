# F84–F86 介面凍結與檔案歸屬（平行實作用）

- **Status**: Frozen（2026-12-27）
- **適用**: [F84](../../features/F84-hermes-cli-skill.md)、[F85](../../features/F85-external-collaborator-mailbox.md)、[F86](../../features/F86-thin-mcp.md)；ADR-0061／0062／0063
- **基準**: `plan/hermes-integration` @ `6b7519a`（main @ `fc0278e` + 規劃文件）

本文件凍結三個 feature 之間的跨界契約，讓三個 worker 在各自 worktree 平行實作。凡本文件與 feature／ADR 文字不一致，以本文件為準（ADR 的錯誤碼數值已在此重新編排，見 §2.3）。

---

## 0. Phase 0：契約先落地（已完成，位於 `plan/hermes-integration`）

Phase 0 是 `plan/hermes-integration` 上的一個只含型別的 commit（**不在 `main`**：直接推 main 會打斷發版 CI，feature 也不得直接落在 main）。三個 feature 分支一律從 `plan/hermes-integration` 開出（`git worktree add .worktrees/<f> -b feat/<f>-… plan/hermes-integration`），之後若 plan 分支有更新（例如本文件的變更紀錄）就 rebase 到它上面；整合時由 lead 依 F84 → F85 → F86 合併。Phase 0 內容：

1. `crates/wells-protocol/src/collab.rs`（測試在 `collab_tests.rs`）：§2 的全部 DTO、方法名常數、錯誤碼常數、`limits`、`validate_collaborator_id`，以及 serde 往返單元測試（JSON fixture 鎖定 §2 的 JSON 形狀；含 `flatten` + adjacently tagged 事件往返）。
2. `crates/wells-protocol/src/lib.rs`：只加一行 `pub mod collab;`（不加 `pub use`，消費端一律寫 `wells_protocol::collab::…`，避免大段 re-export 衝突）。
3. `crates/wells-core/src/discover.rs`（測試在 `discover_tests.rs`）：§1 的 DTO、`OWNER_LABEL` 常數與純函式 `assemble_discover_report`（含單元測試）。**`collect_discover_report` 不在 Phase 0**（連 stub 都沒有），由 F84 新增並擁有其函式本體。
4. `crates/wells-core/src/lib.rs`：加一行 `pub mod discover;`。

Phase 0 **不**修改 `ALL_METHODS`、`schema.rs`、`server.rs`（schema 測試要求方法清單與 schema 一致，這些由 F85 一起登錄）。

---

## 1. F84 → F86 契約：`wells-core::discover`

檔案：`crates/wells-core/src/discover.rs`（Phase 0 已有型別與 `assemble_discover_report`；F84 新增 `collect_discover_report` 並擁有此檔後續修改）。`compatible` 的定義：協定版本相同即為 `true`（binary 版本不同仍 `true`，但帶 `hint`）；`state` 為 `AgentState::as_str()`（`idle`、`working`、`blocked`、`done`、`error`），行程已結束時為 `exited`。

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverReport {
    pub cli: DiscoverCli,
    pub protocol_version: String,          // wells_protocol::PROTOCOL_VERSION
    pub daemon: DiscoverDaemon,
    pub state_dir: String,
    pub caller: DiscoverCaller,
    pub agents: Vec<DiscoverAgent>,
    pub sessions: Vec<DiscoverSession>,
}

pub struct DiscoverCli { pub path: String, pub version: String }      // current_exe, BINARY_VERSION

pub struct DiscoverDaemon {
    pub running: bool,
    pub socket: String,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub version: Option<String>,          // ServerStatusResult.binary_version
    #[serde(default, skip_serializing_if = "Option::is_none")] pub protocol_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub compatible: Option<bool>,          // handshake::check_daemon_version
    #[serde(default, skip_serializing_if = "Option::is_none")] pub hint: Option<String>,             // format_version_warning 或連線錯誤
}

pub struct DiscoverCaller {
    pub in_wells_session: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub session_id: Option<String>,       // $WELLS_SESSION_ID
}

pub struct DiscoverAgent { pub kind: String, pub binary: String, pub on_path: bool }   // 由 AgentRegistry preset 產生，排除 "shell"

pub struct DiscoverSession {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub name: Option<String>,
    pub state: String,                                                                        // AgentState 的 snake_case，或 "exited"
    #[serde(default, skip_serializing_if = "Option::is_none")] pub owner: Option<String>,    // labels["wells.owner"]
}

pub struct DiscoverInput {
    pub cli_path: String,
    pub cli_version: String,
    pub socket: String,
    pub state_dir: String,
    pub status: Result<ServerStatusResult, String>,   // Err = 連不上 daemon 的訊息
    pub sessions: Vec<SessionInfo>,
    pub env_session_id: Option<String>,
    pub agents: Vec<DiscoverAgent>,
}

pub fn assemble_discover_report(input: DiscoverInput) -> DiscoverReport;              // 純函式，Phase 0
// F84 新增（不在 Phase 0）：
pub async fn collect_discover_report(paths: &RuntimePaths) -> DiscoverReport;        // 永不啟動 daemon、永不回傳錯誤
```

（上面省略的 derive 與 serde 屬性同 `DiscoverReport`：`Debug, Clone, PartialEq, Eq, Serialize, Deserialize`。）

JSON（`wells discover --json` 與 MCP `wells_discover` 的 `structuredContent` 完全相同）：
```json
{"cli":{"path":"/Users/me/.local/bin/wells","version":"0.4.4"},
 "protocol_version":"0.1.0",
 "daemon":{"running":true,"socket":"/tmp/wells-501/daemon.sock","version":"0.4.4","protocol_version":"0.1.0","compatible":true},
 "state_dir":"…","caller":{"in_wells_session":false},
 "agents":[{"kind":"claude","binary":"claude","on_path":true}],
 "sessions":[{"id":"…","address":"t3","name":"fix-login","state":"working","owner":"collab:friday"}]}
```
daemon 未執行：`daemon = {"running":false,"socket":"…","hint":"…"}`、`sessions = []`。

---

## 2. F85 → F86 契約：`collab.*` JSON-RPC

檔案：`crates/wells-protocol/src/collab.rs`（Phase 0 建立；之後只有 F85 可改，且需走 §6 變更控制）。所有結構 `#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]`，params 結構加 `#[serde(deny_unknown_fields)]`（serde 不支援 `deny_unknown_fields` 與 `flatten` 併用，因此協作者側 params 的 `as`／`token` 是**直接欄位**，由 `collab_params!` 巨集產生並實作 `CollabAuthed::auth()`）；`Option` 欄位一律 `#[serde(default, skip_serializing_if = "Option::is_none")]`，`Vec` 欄位 `#[serde(default)]`；enum 一律 `rename_all = "snake_case"`。

### 2.1 方法名與通知

```rust
pub mod collab_method {
    pub const REGISTER: &str      = "collab.register";
    pub const LIST: &str          = "collab.list";
    pub const DISPATCH: &str      = "collab.dispatch";
    pub const SEND: &str          = "collab.send";
    pub const READ: &str          = "collab.read";
    pub const TASK_GET: &str      = "collab.task_get";
    pub const TASK_LIST: &str     = "collab.task_list";
    pub const CLOSE: &str         = "collab.close";
    pub const EVENTS: &str        = "collab.events";
    pub const ACK: &str           = "collab.ack";
    pub const INBOX_POST: &str    = "collab.inbox_post";      // worker 側
    pub const RESULT_SUBMIT: &str = "collab.result_submit";   // worker 側
}
pub const COLLAB_EVENT_NOTIFICATION: &str = "collab.event";   // collab.events follow=true 時的串流通知
pub const ALL_COLLAB_METHODS: [&str; 12] = [ /* 上列 12 個，依此順序 */ ];
```
`PROTOCOL_VERSION` 不變（新增方法屬向後相容）；舊 daemon 回 `-32601` 時，CLI 與 MCP 一律轉成「daemon 版本過舊，請重啟 Wells daemon」。

### 2.2 共用型別

```rust
pub struct CollabAuth {                       // 由 CollabAuthed::auth() 取得；協作者側 params 以直接欄位攜帶
    #[serde(rename = "as")] pub as_id: String,
    pub token: String,
}
pub trait CollabAuthed { fn auth(&self) -> CollabAuth; }
// 協作者側 params 皆有：#[serde(rename = "as")] pub as_id: String, pub token: String

pub enum TaskState { Starting, Working, NeedsYou, Done, Error, Exited, Closed }

pub enum MessageDirection { ToWorker, ToCollaborator }

pub enum MessageState {
    // ToWorker
    Accepted, Queued, Typed, Replied, TimedOut, BlockedRefused, Cancelled, DuplicateIgnored,
    // typed = 位元組寫入且 F74 已驗證 Enter；session.deliver 回 Sent 但帶「卡住」reason 時一律記為 TimedOut（附 reason），絕不記為 Typed
    // ToCollaborator
    Stored, Fetched, Acked,
}

pub struct MessageInfo {
    pub msg_id: String,                       // "m-<unix_ms>-<8 hex>"
    pub task_id: String,
    pub direction: MessageDirection,
    pub state: MessageState,
    pub client_msg_id: Option<String>,
    pub re: Option<String>,                   // 回覆對象 msg_id
    pub delivery_id: Option<String>,          // SessionDeliverResult.delivery_id
    pub reason: Option<String>,
    pub forwarded: Vec<String>,               // bridge sink 名稱，例如 "file"；永不代表 Hermes 已收到
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

pub enum ResultStatus { Done, Blocked, Failed }
pub enum TestStatus { Pass, Fail }

pub struct TestEvidence { pub command: String, pub status: TestStatus, pub log_path: Option<String> }
pub struct ArtifactRef  { pub path: String, pub size: u64, pub sha256: String }

pub struct TaskResult {
    pub task_id: String,
    pub status: ResultStatus,
    pub summary: String,
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub tests: Vec<TestEvidence>,
    pub artifacts: Vec<ArtifactRef>,
    pub blockers: Vec<String>,
    pub submitted_at_ms: u64,
    pub self_reported: bool,                  // 永遠 true
}

pub struct TaskInfo {
    pub task_id: String,                      // "k-<unix_ms>-<8 hex>"
    pub owner: String,                        // collaborator id
    pub session_id: SessionId,
    pub address: Option<String>,
    pub name: String,
    pub cwd: String,
    pub agent: String,
    pub state: TaskState,
    pub client_task_id: Option<String>,
    pub created_at_ms: u64,
    pub last_result: Option<TaskResult>,
    pub messages: Vec<MessageInfo>,           // 只有 task_get 填（最新 50 筆）；其他回傳為空
}

pub struct CollaboratorInfo {
    pub id: String,
    pub display: Option<String>,
    pub roots: Vec<String>,                   // canonical
    pub bound_session_id: Option<SessionId>,
    pub created_at_ms: u64,
    pub open_tasks: usize,
    pub latest_seq: u64,
    pub acked_seq: u64,
}
```

上限（daemon 強制，F86 前置檢查用同一組常數 `collab::limits::*`）：
`ID_MAX = 48`（`^[a-z0-9][a-z0-9-]{0,47}$`，保留 `user`、`wells`、`wells-*`）、`TEXT_MAX_BYTES = 65_536`、`SUMMARY_MAX_CHARS = 4_000`、`TESTS_MAX = 20`、`ARTIFACTS_MAX = 50`、`BLOCKERS_MAX = 20`、`BLOCKER_MAX_CHARS = 500`、`READ_LINES_MAX = 500`、`EVENTS_LIMIT_DEFAULT = 100`、`EVENTS_LIMIT_MAX = 200`、`EVENTS_WAIT_MS_MAX = 30_000`、`RETENTION_EVENTS = 10_000`、`RETENTION_DAYS = 14`。

### 2.3 錯誤碼

```rust
pub mod collab_error {
    pub const CALL_FROM_SESSION: i32    = -32010; // 對端 pgid 屬受管 session 且非 bound session
    pub const NOT_OWNED: i32            = -32011; // 目標 session／task 不屬此協作者（worker 側：呼叫者不屬任何該協作者的任務）
    pub const UNKNOWN_COLLABORATOR: i32 = -32012;
    pub const BAD_TOKEN: i32            = -32013;
    pub const OUTSIDE_ROOTS: i32        = -32014; // cwd／artifact／log 路徑越界
    pub const AGENT_NOT_ALLOWED: i32    = -32015; // 未註冊 adapter 或 "shell"
    pub const INVALID_RESULT: i32       = -32016; // result_submit 驗證失敗
    pub const SESSION_MISMATCH: i32     = -32017; // worker 側宣稱的 session_id 與對端 pgid 不符
}
```
其餘沿用 `error_code::{INVALID_PARAMS, SESSION_NOT_FOUND, SESSION_ALREADY_EXITED, TIMEOUT, INTERNAL_ERROR}`。`-32018`～`-32019` 保留給 F85 內部擴充（需 §6）。`-32020`～`-32026` 已被 desktop 使用，不得重用。`error.data` 可帶 `{"detail": "..."}`，不得含 token 或檔案內容。

### 2.4 方法 params／result

| 方法 | Params（JSON 欄位） | Result |
| :--- | :--- | :--- |
| `collab.register` | `CollabRegisterParams { id, roots: Vec<String>, display?, bind_session?: String, replace: bool }` | `CollabRegisterResult { collaborator: CollaboratorInfo, token_path: String, created: bool }`（daemon 產生 token、寫 `0600` 檔，**永不**回傳 token 本身；`replace=false` 且已存在 → `INVALID_PARAMS`） |
| `collab.list` | `CollabListParams {}`（不需 auth） | `CollabListResult { collaborators: Vec<CollaboratorInfo> }` |
| `collab.dispatch` | `CollabDispatchParams { as_id("as"), token, name, cwd, agent, message?, client_task_id? }`（v1 **不接受** `args`、`env`、`command`） | `TaskInfo` |
| `collab.send` | `CollabSendParams { as_id("as"), token, task, text, client_msg_id? }`（`task` = task_id、或 owned session 的名稱／位址／ID；owned 依 §2.4 的 `TaskRecord` 判定） | `MessageInfo`（**非阻塞**：內部 `session.deliver` 帶 `timeout_ms = 0`，回傳時狀態為 `typed`／`queued`／`timed_out`（`Sent` 但帶卡住 reason）／`blocked_refused`／`duplicate_ignored`；之後的轉換以 `delivery` 事件通知） |
| `collab.read` | `CollabReadParams { as_id("as"), token, task, lines?: u32 }` | `CollabReadResult { task_id, session_id, content: String, lines: u32 }` |
| `collab.task_get` | `CollabTaskGetParams { as_id("as"), token, task }` | `TaskInfo`（含 `messages`） |
| `collab.task_list` | `CollabTaskListParams { as_id("as"), token, include_closed: bool }` | `CollabTaskListResult { tasks: Vec<TaskInfo> }` |
| `collab.close` | `CollabCloseParams { as_id("as"), token, task }` | `CollabCloseResult { task_id, session_id, killed: bool, removed: bool }` |
| `collab.events` | `CollabEventsParams { as_id("as"), token, since: EventCursor, limit?: u32, wait_ms?: u64, follow: bool }` | `follow=false`：`CollabEventsResult { events: Vec<CollabEvent>, next_since: u64, acked_seq: u64, oldest_seq: u64, latest_seq: u64 }`；`follow=true`：`CollabEventsSubscribed { subscribed: true, replayed: usize }` 後在同一連線送 `collab.event` 通知（params = `CollabEvent`） |
| `collab.ack` | `CollabAckParams { as_id("as"), token, seq: u64 }` | `CollabAckResult { acked_seq: u64 }`（單調；小於現值不變；大於 `latest_seq` → `INVALID_PARAMS`） |
| `collab.inbox_post` | `CollabInboxPostParams { session_id: SessionId, collaborator: String, text, re? }` | `MessageInfo`（`direction = to_collaborator`、`state = stored`） |
| `collab.result_submit` | `CollabResultSubmitParams { session_id, status: ResultStatus, summary, branch?, commit?, tests: Vec<TestEvidence>, artifacts: Vec<String>, blockers: Vec<String> }` | `TaskResult` |

`EventCursor`（`#[serde(untagged)]`）：`Seq(u64)` 或字串 `"acked"`（以 `Acked` 單元變體 + 自訂反序列化實作，Phase 0 鎖測試）。`since` 語意為「回傳 `seq > since`」。`wait_ms` 只在沒有新事件時阻塞，最多 `EVENTS_WAIT_MS_MAX`；`follow=true` 時忽略 `limit`／`wait_ms`。MCP 只用 `follow=false`（`MockDaemon` 不支援串流，這也讓 F86 可在 F85 合併前測試）。

授權順序（daemon，每個協作者側方法）：`getpeereid` euid → `UNKNOWN_COLLABORATOR` → `BAD_TOKEN` → `CALL_FROM_SESSION`（bound session 例外）→ 方法特定範圍檢查。worker 側方法：euid → 對端必須「屬於」`session_id`（否則 `SESSION_MISMATCH`）→ 該 session 或其祖先有屬於此協作者的開啟中 `TaskRecord`（否則 `NOT_OWNED`）。

- **對端屬於 session 的判定**（`CALL_FROM_SESSION` 與 `SESSION_MISMATCH` 共用）：對端 pid（`LOCAL_PEERPID`）本身或其任一祖先（沿 ppid 往上走到 pid 1，最多 64 層）的 pgid **或** sid 等於該 session 的 pgid。
- **歸屬來源**：只認 `collab.dispatch` 建立並持久化的開啟中 `TaskRecord`（該 session 本身，或沿 `parent_session_id` 往上的祖先）。`wells.owner` 標籤只供顯示（`wells ls`、`discover`），**永不**授予任何範圍。
- **`collab.send` 的投遞對應**：`session.deliver` 回 `Sent` 但帶「卡住」reason（F74 的 Enter 驗證失敗）時，`MessageState` 記為 `timed_out` 並帶該 reason，絕不記為 `typed`。

### 2.5 事件紀錄

```rust
pub struct CollabEvent {
    pub seq: u64,                              // 每協作者單調遞增，從 1 開始
    pub event_id: String,                      // "<collaborator>:<seq>"，重放時不變，供消費者去重
    pub ts_ms: u64,
    pub task_id: Option<String>,
    pub session_id: Option<SessionId>,
    #[serde(flatten)] pub payload: CollabEventPayload,
}

#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum CollabEventPayload {
    TaskStarted { task: TaskInfo },
    Status { state: StatusEventState, message: Option<String>, exit_code: Option<i32>, signal: Option<String> },
    Delivery { message: MessageInfo },
    Message { message: MessageInfo, body: Option<String>, body_path: Option<String> },  // 長內容只給 body_path（ADR-0059 門檻）
    Result { result: TaskResult },
    TaskClosed { killed: bool, removed: bool },
    Gap { from_seq: u64, to_seq: u64 },        // 已被保留機制刪除的區間（含端點）；不寫入檔案，只在重放時合成
}

pub enum StatusEventState { Done, Error, NeedsYou, Exited }
```
JSON 範例（磁碟 `events.jsonl` 每行與線上格式相同，`gap` 除外）：
```json
{"seq":42,"event_id":"friday:42","ts_ms":1767000000000,"task_id":"k-…","session_id":"…","type":"status","data":{"state":"done","message":"tests pass"}}
{"seq":0,"event_id":"friday:gap:1-17","ts_ms":1767000000000,"type":"gap","data":{"from_seq":1,"to_seq":17}}
```
`gap` 事件的 `seq` 固定為 `0`、`event_id = "<id>:gap:<from>-<to>"`，消費者不得以它推進游標（`next_since` 由 daemon 計算）。若 serde 的 `flatten` + adjacently tagged 往返測試在 Phase 0 失敗，**停止並依 §6 回報**，不得自行改 JSON 形狀。

### 2.6 信封（F85 內部，但 F86 文件會引用）

`<wells from="collab:<id>" msg="<msg_id>" reply="wells send collab:<id> --re <msg_id> \"...\"">body</wells>`：於 `wells_protocol::MessageEnvelope` 新增 `msg: Option<String>`（序列化於 `from` 之後、`reply` 之前）。此欄位屬 F85。

---

## 3. 各 feature 新增的 CLI 介面

| Feature | 指令 | 實作位置 | `main.rs` 登錄 |
| :--- | :--- | :--- | :--- |
| F84 | `wells discover [--json]` | `crates/wells-cli/src/discover.rs`（`pub struct DiscoverArgs`、`pub fn run(socket: Option<PathBuf>, args) -> ExitCode`） | `mod discover;`、`Discover(discover::DiscoverArgs)`、一個 match arm |
| F84 | `wells skill sync … --target hermes --hermes-profile <name> [--hermes-root <dir>]`；`wells skill status --target hermes --hermes-profile <name> [--hermes-root] [--json]`；`wells skill uninstall --target hermes --hermes-profile <name> [--hermes-root] [--dry-run] [--json]` | `crates/wells-cli/src/skill/`（既有模組，F84 擁有）；核心 `crates/wells-core/src/skills/hermes.rs` | 無（`Skill` 已登錄） |
| F85 | `wells collab register <id> --root <dir>… [--display <s>] [--bind-session <target>] [--replace] [--json]`；`collab ls [--json]`；`collab dispatch --as <id> --name <n> --cwd <dir> --agent <kind> [--message <text>] [--client-task-id <s>] [--json]`；`collab send --as <id> <task> <text> [--client-msg-id <s>] [--json]`；`collab read --as <id> <task> [--lines N]`；`collab task --as <id> <task> [--json]`；`collab tasks --as <id> [--all] [--json]`；`collab events --as <id> [--since <seq>\|acked] [--limit N] [--wait-ms N] [--follow] [--json]`；`collab ack --as <id> <seq>`；`collab close --as <id> <task> [--json]`；`collab bridge --as <id> --sink stdout\|file:<dir> [--since <seq>\|acked]` | `crates/wells-cli/src/collab/`（`mod.rs` 定義 `CollabCommand` 與 `pub fn run`） | `mod collab;`、`Collab { #[command(subcommand)] action: collab::CollabCommand }`、一個 match arm |
| F85 | `wells result submit [--status done\|blocked\|failed] --summary <s> [--branch] [--commit] [--test <cmd> --test-status pass\|fail [--test-log <path>]]… [--artifact <path>]… [--blocker <s>]… [--json]` | `crates/wells-cli/src/collab/result.rs`（`ResultCommand`） | `Result { #[command(subcommand)] action: collab::ResultCommand }`、一個 match arm |
| F85 | `wells send collab:<id> [--re <msg_id>] <text>` | `crates/wells-cli/src/collab/send.rs`（`pub fn send_to_collaborator`） | `Commands::Send` 新增 `#[arg(long, value_name = "MSG_ID")] re: Option<String>`，`Send` arm 開頭一個 `if target.starts_with("collab:")` 分支 |
| F86 | `wells mcp serve --as <id> [--allow-mutate] [--root <dir>]…`；`wells mcp print-config hermes --as <id> [--profile <name>] [--allow-mutate]` | `crates/wells-cli/src/mcp/`（`mod.rs` 定義 `McpCommand` 與 `pub fn run`） | `mod mcp;`、`Mcp { #[command(subcommand)] action: mcp::McpCommand }`、一個 match arm |

`--as` 讀 `<state_dir>/collab/<id>/token`（`crates/wells-cli/src/collab/auth.rs::load_auth(id) -> Result<CollabAuth, String>`，F85 提供、F86 重用）。F86 在 F85 合併前以自己的 `mcp/auth_shim.rs` 讀同一路徑，F85 合併後改用 `collab::auth::load_auth` 並刪除 shim。

---

## 4. 檔案歸屬

### 4.1 各自新增（只有擁有者可建立與修改）

- **F84**：`crates/wells-core/src/discover.rs`（Phase 0 之後）、`crates/wells-core/src/skills/hermes.rs`、`crates/wells-core/src/skills/tests_hermes.rs`、`crates/wells-cli/src/discover.rs`、`crates/wells-core/assets/skills/wells/references/external-callers.md`、`crates/wells-core/assets/skills/wells/references/hermes.md`（建立者）、`crates/wells-cli/tests/hermes_skill_cli.rs`、`crates/wells-cli/tests/external_caller_cli.rs`；並修改既有 `crates/wells-core/src/skills/{mod.rs, plan.rs, apply.rs, ledger.rs, builtin.rs, status.rs}` 與 `crates/wells-cli/src/skill/*`（F85、F86 不碰這些）。
- **F85**：`crates/wells-protocol/src/collab.rs`（Phase 0 之後）、`crates/wells-core/src/collab/`（`mod.rs`、`store.rs`、`auth.rs`、`peer.rs`、`scope.rs`、`events.rs`、`messages.rs`、`results.rs`、`dispatch.rs`、`tests_*.rs`）、`crates/wells-cli/src/collab/`（`mod.rs`、`auth.rs`、`send.rs`、`result.rs`、`bridge.rs`、`tests.rs`）、`crates/wells-cli/tests/collab_cli.rs`、`crates/wells-cli/tests/collab_bridge_cli.rs`；並修改既有 `crates/wells-core/src/server.rs`、`crates/wells-core/src/message.rs`（信封 `msg`）、`crates/wells-protocol/src/message.rs`、`crates/wells-cli/src/messaging.rs`。
- **F86**：`crates/wells-cli/src/mcp/`（`mod.rs`、`protocol.rs`、`tools.rs`、`serve.rs`、`backend.rs`、`auth_shim.rs`（暫時）、`tests.rs`）、`crates/wells-test-harness/src/mcp_client.rs`（stdio JSON-RPC 驅動）、`crates/wells-cli/tests/mcp_cli.rs`。

### 4.2 共用檔：只加自己最小、連續的登錄行

| 檔案 | F84 | F85 | F86 |
| :--- | :--- | :--- | :--- |
| `crates/wells-cli/src/main.rs` | `mod discover;`；`Discover` 變體；1 個 arm | `mod collab;`；`Collab`、`Result` 變體；2 個 arm；`Send` 的 `re` 欄位與 1 個分支 | `mod mcp;`；`Mcp` 變體；1 個 arm |
| `crates/wells-core/src/lib.rs` | （Phase 0 已加 `discover`） | `pub mod collab;` | — |
| `crates/wells-protocol/src/lib.rs` | — | （Phase 0 已加 `collab`） | — |
| `crates/wells-protocol/src/methods.rs` | — | `ALL_METHODS` 長度與 12 個 `collab_method::*`；`ALL_NOTIFICATIONS` 加 `collab.event` | — |
| `crates/wells-protocol/src/schema.rs` | — | 12 個方法、1 個通知、8 個錯誤碼與對應測試 | — |
| `crates/wells-core/src/server.rs` | — | 擁有（peer 資訊、`collab.*` 分派、事件串流升級） | — |
| `crates/wells-test-harness/src/lib.rs` | — | `mock_agents` 新工廠方法的 re-export（若有） | `pub mod mcp_client;` 與 1 行 `pub use` |
| `crates/wells-test-harness/src/sandbox.rs` | `WELLS_HERMES_ROOT` 預設指向 `<root>/hermes-root`、建立空的假 Hermes root | — | — |
| `crates/wells-test-harness/src/mock_agents.rs` | — | `write_collab_replier`（執行 `wells send collab:` 與 `wells result submit` 的假 agent） | — |
| `crates/wells-core/assets/skills/wells/SKILL.md` | 「If you are not inside Wells」段落、description 擴充 | 「Messages from external collaborators」段落（worker 規則） | — |
| `references/hermes.md` | **建立並擁有**基礎內容 | 只在檔尾追加 `## Collaborator mailbox (F85)` 一節 | 只在檔尾追加 `## MCP (F86)` 一節 |
| `crates/wells-core/src/skills/builtin.rs` | 加 `external-callers.md`；新增 Hermes 專用檔清單 `HERMES_EXTRA_FILES` | — | — |
| `features/README.md`、`docs/adr/README.md`、各自 `FXX-*.md` | 只改 F84 列／ADR-0061 列與 F84 文件 | 只改 F85 列／ADR-0062 列與 F85 文件 | 只改 F86 列／ADR-0063 列與 F86 文件 |

規則：

1. 共用檔中每個 worker 的改動必須是**連續區塊**，放在既有清單的**末端**（例如 `mod` 清單最後、`Commands` enum 最後一個變體之後、match 最後一個 arm 之前），不重排、不重新格式化他人的行；`cargo fmt` 造成的移動除外。
2. 不得順手修改共用檔中與自己 feature 無關的程式碼或文件。
3. 文件中出現的 `wells` 指令必須與自己的程式同一個 commit 進入（doc_lint 會解析），因此 F85／F86 的 skill 文字只能在各自 worktree 中加入。
4. 衝突由整合者（lead）解決；worker 不 rebase 別人的 feature 分支。

---

## 5. F86 在 F84／F85 合併前如何測試

- **協定與工具（unit）**：全部以 `wells_protocol::collab` 型別與 `collab::limits` 常數撰寫；`mcp/backend.rs` 定義
  ```rust
  pub trait Backend {
      async fn discover(&self) -> DiscoverReport;
      async fn call<P: Serialize + Sync, R: DeserializeOwned>(&self, method: &str, params: &P) -> Result<R, BackendError>;
  }
  pub enum BackendError { Rpc { code: i32, message: String }, Unavailable(String) }
  ```
  單元測試用記憶體 `FakeBackend`（以 §2 JSON fixture 回應），涵蓋 `isError` 與 JSON-RPC 錯誤的對應（§2.3 每個錯誤碼一個案例）。
- **整合（`TestSandbox`）**：以 `MockDaemon::start(socket, results)` 對每個 `collab.*` 方法提供 §2 的 canned JSON，啟動真正的 `wells mcp serve` 子行程並經 `mcp_client.rs` 對話；`MockDaemon::requested_methods()` 驗證 MCP 只呼叫預期方法、唯讀模式從不呼叫變更方法。長輪詢以 canned `collab.events` 結果驗證參數轉送（`wait_ms` 上限），真實阻塞行為在 F85 合併後補一條真實 daemon 整合測試。
- **discover**：F84 合併前，`Backend::discover` 的真實實作暫以 `assemble_discover_report`（Phase 0）+ `DaemonClient::status`／`session_list` 組裝；F84 合併後改呼叫 `collect_discover_report`（一行），整合者在合併 F86 時確認。
- **整合順序**：F84 → F85 → F86。每次合併後整合者在整合分支（`plan/hermes-integration`，或 lead 指定的分支）跑完整 hooks；F86 合併前 rebase 到含 F84、F85 的整合分支，刪除 `auth_shim.rs`、改用真實 `load_auth`／`collect_discover_report`，並把一條 MockDaemon 整合測試換成真實 daemon 的端到端（dispatch 假 agent → events 取到 `done` → close 零孤兒）。
- 所有測試不執行真實 `hermes`／`claude`／`codex`，不碰真實 `~/.hermes`、`~/.claude`、`~/.config`、`~/Library`、Keychain、網路。

---

## 6. 變更控制

1. 本文件 §1、§2、§3 的名稱、欄位、型別、JSON 形狀、錯誤碼、上限常數與 CLI 旗標為凍結契約。
2. worker 需要任何契約變更（含新增欄位、改名、改語意、新錯誤碼、改 JSON 形狀）時，**先停下並以 SendMessage 告知 lead**：說明變更、原因、受影響的 feature。lead 同意後更新本文件（記錄於下方變更紀錄）並通知其他 worker，才可實作。
3. 純內部實作（不影響 §1–§3 的可觀察行為）不需申請。
4. 發現本文件與既有程式碼矛盾時，同樣先回報，不得自行選邊。

### 變更紀錄

| 日期 | 變更 | 核准 |
| :--- | :--- | :--- |
| 2026-12-27 | 初版凍結 | — |
| 2026-12-27 | F85 釐清（DTO／JSON／錯誤碼不變）：(1) 對端屬於 session = 對端或其祖先（ppid 走到 pid 1，上限 64 層）的 pgid 或 sid 等於 session pgid，適用 `CALL_FROM_SESSION` 與 `SESSION_MISMATCH`；(2) 歸屬只來自 `collab.dispatch` 建立的持久化開啟中 `TaskRecord`（session 本身或沿 `parent_session_id` 的祖先），`wells.owner` 標籤只供顯示、不授予範圍；(3) `session.deliver` 回 `Sent` 但帶卡住 reason 時記為 `timed_out`（附 reason），絕不記為 `typed`（`typed` = Enter 已驗證） | lead |
| 2026-12-27 | Phase 0 改落在 `plan/hermes-integration`（非 main）；協作者 params 的 `as`／`token` 由 flatten 改為直接欄位（JSON 不變，serde 限制）；`collect_discover_report` 明確歸 F84 | lead |
| 2026-12-27 | F86 釐清（DTO 不變）：(1) MCP 依 ADR-0063 走 `initialize` 協商，2026-07-28 的 `server/discover` 雙版本支援列為後續；(2) 不支援 `2025-03-26`（需 batch，F86 拒絕 batch），改提供 `2025-11-25`；(3) `wells_dispatch` 必填 `name`（對齊 `CollabDispatchParams.name`）；(4) daemon 未啟動時，`wells_discover` 回 `daemon.running: false`，其他唯讀工具回 `isError: true` 且 structured content 帶 `daemon.running: false`；(5) `wells_discover` 與 CLI 一致列出所有 session 名稱（同 euid 本機資訊，不授予範圍） | lead |
| 2026-12-27 | 整合時核准（DTO 不變）：`collab.send` 可回 `replied`（worker 在 Enter 驗證完成前已回覆），F86 需接受此狀態 | lead |
