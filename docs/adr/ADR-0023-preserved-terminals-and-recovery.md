# ADR-0023: 保留終端、故障恢復與 OSC 7577 相容策略（F39）

- **Status**: Accepted
- **Date**: 2026-12-15
- **Related Features**: `F39`

## Context

在既有架構中（ADR-0008、ADR-0010），`wells` 已將 session 生命週期與 `agent_session_hash` 持久化至 `<state_dir>/sessions/<id>.json`，但在背景 daemon 崩潰（`SIGKILL` / 斷電 / 系統重啟）或重啟（`wells server stop && wells server start`）後，daemon 只會將未結束的 session 標記為 `lost`，無法自動或依需求重建使用者明確選擇保留的終端工作區。

此外，實務上還面臨四項關鍵需求與安全邊界：

1. **明確選擇保留（Explicit Opt-In）**：一般短命工作或已完成任務不應在 daemon 重啟時被盲目復活；僅使用者明確標記為 `preserved` 的 session，且屬於「被 daemon 崩潰或關閉中斷」而非「使用者手動終止（`wells kill`）或先前已正常結束」者，才可被恢復。
2. **即時最後目錄追蹤（OSC 7）與失效目錄降級**：session 啟動時的初始 `cwd` 常與實際工作目錄不同（使用者或 Agent 在終端內 `cd` 至子目錄或 worktree）。重啟後應以最後回報的工作目錄（`last_cwd`）重建；若該目錄在重啟前已被刪除，絕不可令 daemon 崩潰，而必須安全降級至原始 `cwd` -> `$HOME` -> `/tmp` 並回報明確結構化警告。
3. **OSC 7577（Program Resume Protocol）研究與相容性**：
   - **OSC 7**（標準目錄回報）：`\x1b]7;file://<host>/<percent-encoded-path>(\x07|\x1b\\)`，用於即時更新 `last_cwd`（僅接受本機/空 host/`localhost`，過濾遠端 SSH 路徑避免汙染本機目錄）。
   - **OSC 7501**（ADR-0003，Program Status Protocol）：`\x1b]7501;state=...(\x07|\x1b\\)`，用於回報語意狀態與 `session_hash`。
   - **OSC 7577**（Program Resume Protocol，與 Herdr / 現代終端恢復生態相容）：讓終端內執行的程式主動宣告「若終端崩潰或重啟，應如何恢復自己」，並於正常退出時送出 `clear=1` 清除恢復註冊。其核心機制包含：
     - 由終端宿主為每個 PTY 注入每會話隨機密鑰環境變數 **`OSC7577_TOKEN`**；
     - 程式輸出 `\x1b]7577;...(\x07|\x1b\\)`（支援 `;` 與 `:` 分隔的鍵值對，含 `pid`、`time`、`argv`（base64 JSON 陣列或 NUL 分隔向量）、`cwd`、`mac`（基於 `OSC7577_TOKEN` 的 SHA-256 驗證碼）、`clear=1`，以及實務擴充鍵 `resume` / `cmd`、`session_hash` / `session` / `sid`、`agent`、`preserve`）；
     - **安全威脅模型**：終端輸出流（stdout/PTY）本質上屬於**不可信任資料源**（例如使用者 `cat` 一個惡意 log、瀏覽遠端 SSH 輸出或執行不受信任的工具都可能印出偽造的 `\x1b]7577;...` 序列）。若終端盲目執行來自 PTY 流的任意指令，將構成嚴重的終端逃逸／任意指令執行漏洞（RCE）。
4. **重複啟動防護（Idempotency & Concurrency）**：daemon 啟動自動恢復與使用者／腳本並發呼叫 `wells recover` 絕不可對同一個保留終端重複建立多個副本；跨多次崩潰重啟也不可形成祖先連鎖倍增。

## Options Considered

1. **直接擴充 `SessionRecord` / `SessionInfo` / `SessionSpawnParams` 結構體欄位**：
   - 缺點：`wells-app` 與既有多處測試以 struct literal 建構 `SessionRecord` / `SessionInfo` / `SessionSpawnParams` 且對 `AuditKind` / `DaemonEvent` 做窮舉比對；改動這些共享結構會破壞並行開發的 `wells-app` 並擴大相容風險。
2. **採用獨立持久化恢復儲存（`<state_dir>/recovery/<session_id>.json`）＋ 專用 RPC 方法（`session.preserve`、`session.recover`）（採用）**：
   - 優點：零修改 `SessionRecord`、`SessionInfo`、`SessionMeta`、`SessionSpawnParams`、`AuditKind`、`DaemonEvent` 與 `crates/wells-app/`；沿用 ADR-0008 的原子寫入（temp + `fsync` + `rename`），100% 向後相容既有 `<state_dir>/sessions/*.json`；與 F37/F38 增量 RPC 設計風格一致。
   - 缺點：每個 session 最多多一份小型 JSON 恢復側檔（僅數百位元組，僅在狀態變更或啟用保留／收到 OSC 7/7577 時寫入）。
3. **無條件信任 OSC 7577 的 `cmd`/`argv` 字串**：
   - 缺點：嚴重 RCE 風險（`cat malicious.log` 即可植入下一次重啟自動執行的指令）。
4. **雙層縱深防禦（`OSC7577_TOKEN` MAC 驗證 ＋ 嚴格恢復計畫信任白名單 `validate_recovery_plan`）（採用）**：
   - 優點：同時相容標準 OSC 7577（具 `mac` 驗證與 `clear=1`）與輕量鍵值提示（`cwd`、`agent`、`session_hash`），且在任何情況下皆不允許透過未驗證 PTY 輸出執行任意 shell 指令或注入字元（`; | & $ ( ) \` > < \n`）。

## Decision

### 1. 新增 2 個專用 JSON-RPC 2.0 方法與 DTO（`crates/wells-protocol`）

維持既有 `SessionInfo`、`SessionSpawnParams`、`SessionMeta`、`DaemonEvent` 不變，新增 2 個 RPC 方法（`ALL_METHODS` 由 24 增至 **26**），同步註冊於 OpenRPC 1.3.2 schema：

- **`session.preserve`**（`METHOD_SESSION_PRESERVE`）
  - `SessionPreserveParams`：`target`、`preserved: Option<bool>`（`None` 查詢目前狀態；`Some(true/false)` 切換保留）、`resume_cmd: Option<String>`（使用者顯式指定的恢復指令）、`clear_resume_cmd: bool`。
  - `SessionPreserveResult`：`session_id`、`address`、`name`、`preserved`、`last_cwd`、`recovery_command`、`recovery_source: Option<RecoverySource>`、`manual_terminated`、`recovered_from_session_id`、`warnings`。
- **`session.recover`**（`METHOD_SESSION_RECOVER`）
  - `SessionRecoverParams`：`target: Option<String>`（省略時掃描全部保留紀錄）、`dry_run: bool`、`include_exited: bool`（僅在顯式要求時允許恢復正常結束的保留終端；`manual_terminated` 永遠禁止恢復）。
  - `SessionRecoverResult`：`dry_run`、`recovered: Vec<RecoveredSessionInfo>`、`skipped: Vec<SkippedRecoveryInfo>`、`warnings: Vec<String>`。
- 共用強型別列舉：
  - `RecoverySource`：`user_explicit` | `agent_adapter` | `osc7577` | `original_command` | `shell_fallback`。
  - `RecoverySkipReason`：`already_running` | `manually_terminated` | `not_preserved` | `exited_cleanly` | `invalid_command` | `owner_alive` | `already_recovered`。

### 2. 獨立原子恢復儲存（`crates/wells-core/src/recovery.rs`）

- 路徑：`<state_dir>/recovery/<session_id>.json`（目錄權限 `0700`，session ID 沿用嚴格 `[A-Za-z0-9_-]` 驗證防止路徑穿越，寫入採用 `write_json_atomic`）。
- `RecoveryRecord` 欄位（所有新欄位均設 `#[serde(default)]`）：`schema_version`、`session_id`、`address`、`name`、`labels`、`command`、`cwd`、`last_cwd`、`cols`、`rows`、`meta`、`preserved`、`recovery_command`（使用者顯式指令）、`recovery_source`、`osc7577_hint`（獨立儲存來自 PTY 流的未驗證／已驗證提示，絕不覆寫使用者顯式設定）、`manual_terminated`、`interrupted_by_daemon`、`exited_cleanly`、`recovered_from_session_id`、`recovered_into_session_id`、`daemon_pid`、`created_at_ms`、`updated_at_ms`。
- 生命週期旗標零競態語意：
  - **`session.kill` / `session.remove(force=true)`**：發送終止訊號**前**標記 `manual_terminated = true` 並立即落盤。
  - **`SessionManager::shutdown_all`**：向活躍子進程發訊**前**標記 `interrupted_by_daemon = true` 並落盤（不更動 `SessionRecord.events`，維持既有稽核日誌事件序列不變）。
  - **daemon 啟動開檔對帳（`RecoveryStore::open`）**：對所有尚未結束且所屬 `daemon_pid` 已死亡（非其他活著的 daemon）的紀錄，標記 `interrupted_by_daemon = true`。
  - **子進程自行結束（waiter thread）**：僅當 `!manual_terminated && !interrupted_by_daemon` 時標記 `exited_cleanly = true`。

### 3. Chunk-Safe 串流 OSC 7 與 OSC 7577 解析器（`crates/wells-core/src/osc_recovery.rs`）

- 在 PTY reader thread 並行運行 `OscRecoveryScanner`（與 `Osc7501Scanner` 相同等級的 1-byte 切割安全、同時支援 `BEL` `\x07` 與 `ST` `\x1b\\`、4096 bytes payload 硬上限、UTF-8 混排與未閉合序列自我復原）。
- **OSC 7**：解析 `file://[host]/<percent-encoded-path>`，僅接受空 host、`localhost` 或本機 hostname；解碼後須為絕對路徑且不含 NUL/控制字元，即時更新 `last_cwd`。
- **OSC 7577**：
  - spawn PTY 時由作業系統亂數（`/dev/urandom`）產生 256-bit hex `OSC7577_TOKEN` 注入子進程環境。
  - 內建零外部依賴純 Rust SHA-256（RFC 6234）與 Base64 解碼器驗證 `mac` 與 `argv`。
  - 支援 `clear=1`（清除本 session 的 OSC 7577 恢復註冊）、`cwd=`、`argv=`（base64 JSON 陣列或 NUL 分隔）、`resume=` / `cmd=`、`agent=`、`session_hash=` / `session=` / `sid=`、`preserve=`、`pid=`、`time=`、`mac=`。
  - **安全紅線**：PTY 輸出的 `preserve=1` 僅記為 hint，**不得**單方面將使用者未啟用保留的 session 改為 `preserved = true`（防範惡意輸出劫持自動復活）。

### 4. 可信任恢復計畫驗證器（`validate_recovery_plan`）

所有恢復動作（包含啟動自動恢復、`session.recover`、`--dry-run`）統一經過純函式 `validate_recovery_plan`：

1. **資格篩選**：
   - `preserved == false` -> `Skipped(NotPreserved)`。
   - `manual_terminated == true` -> 永遠 `Skipped(ManuallyTerminated)`。
   - `daemon_pid` 屬於另一個存活 daemon -> `Skipped(OwnerAlive)`。
   - `recovered_into_session_id` 已指向既有後繼（活躍或後續已被接替）-> `Skipped(AlreadyRunning)` 或 `Skipped(AlreadyRecovered)`。
   - 來源 ID 或以該來源恢復的 session 仍在執行 -> `Skipped(AlreadyRunning)`。
   - `exited_cleanly && !interrupted_by_daemon && !include_exited` -> `Skipped(ExitedCleanly)`。
2. **指令信任優先序與安全驗證**：
   - **層級 1 — 使用者顯式 `--resume-cmd` (`UserExplicit`)**：須可乾淨拆分為非空 argv、不含 NUL／換行等控制字元、首個可執行檔存在且可執行；若無效或檔案已被刪除，絕不靜默降級執行錯誤指令，直接回傳 `Skipped(InvalidCommand)` 並附明確警告。
   - **層級 2 — 內建 Agent Adapter 原生恢復 (`AgentAdapter`)**：若 session 綁定 `agent_session_hash`（須通過嚴格 hash 驗證：僅 `[A-Za-z0-9._:-]`、長度 4..=128、零 shell 元字元），由 `AgentRegistry` 組出對應原廠恢復指令（如 `claude --resume <hash>`、`codex resume <hash>`），並檢查可執行檔存在；若該 CLI 未安裝於本機，發出警告並安全降級。
   - **層級 3 — 來自 PTY 流的 OSC 7577 提示 (`Osc7577`)**：
     - 嚴禁任何 shell 元字元（`; | & $ ( ) \` > < \n \r \0`）與 shell 直譯器 `-c` 包裝（`sh -c`、`bash -c`、`zsh -c`、`python -c`、`eval` 等）。
     - 若含 `agent` + 合法 `session_hash` 或完全符合內建 Agent Adapter 的原生 resume 樣板（例如 `claude --resume <valid-hash>`），經白名單核准；
     - 若具合法 `mac`（通過本 session `OSC7577_TOKEN` 驗證）且 argv 不含任何 shell 元字元、非 shell `-c`、且首個執行檔存在，核准為受信任 `Osc7577`；
     - 其餘一切未驗證或格式異常的 OSC 7577 指令一律**拒絕**，產出結構化警告（`rejected untrusted OSC 7577 recovery command: ...`），**絕不執行惡意 payload**，並安全降級至下一層。
   - **層級 4 — 原始啟動指令 (`OriginalCommand`) 或安全互動 Shell 降級 (`ShellFallback`)**：若原指令為安全可執行檔則重啟原指令，否則降級為互動 shell（`$SHELL` 或 `/bin/sh`）。
3. **目錄降級**：優先 `last_cwd` -> 原 `cwd` -> `$HOME` -> `/tmp` -> `/`，凡發生降級均記錄明確警告。
4. **並發重複啟動鎖與譜系追蹤**：`SessionManager` 以 `recovery_lock` 序列化恢復判定與 spawn 臨界區；成功恢復出新 session `S_new` 時，同時將 `S_new` 標記為 `preserved = true`（繼承 `recovered_from_session_id = Some(S_old)`）並將 `S_old` 的 `recovered_into_session_id` 原子更新為 `Some(S_new)`，保證重複呼叫與連續多次崩潰重啟均零重複啟動。

### 5. Daemon 啟動自動恢復與 CLI 介面

- **`DaemonServer::run`**：在進入 accept 迴圈前執行一次 `sessions.recover_on_startup()`（可透過環境變數 `WELLS_DISABLE_AUTO_RECOVERY=1` 停用），使啟動完成後 `wells ls` 立即反映已恢復的保留終端。
- **CLI（`crates/wells-cli`）**：
  - `wells run [--preserve] [--resume-cmd <CMD>] ...`：沿用原 `session.spawn`，隨後自動呼叫 `session.preserve`（不更動 `SessionSpawnParams`）。
  - `wells preserve <TARGET> [--on | --off] [--resume-cmd <CMD>] [--clear-resume-cmd] [--json]`
  - `wells recover [--dry-run] [--target <ID>] [--include-exited] [--json]`

## Consequences

- **Positive**:
  - 明確選擇保留的終端在 daemon 崩潰或重啟後，能依最後目錄與受信任恢復資訊自動或手動重建，且具備防重複啟動與譜系去重。
  - 相容標準 OSC 7 與 OSC 7577（含 `OSC7577_TOKEN` + SHA-256 `mac` 與 `clear=1`），同時透過白名單驗證杜絕終端輸出注入 RCE 風險。
  - 零新增外部 crate 依賴、零修改 `crates/wells-app/` 與既有多個共享 struct。
- **Trade-offs / Risks**:
  - 在未安裝真實原廠 CLI（如 `claude`/`codex`）的環境中，依 `agent_session_hash` 產生的原生恢復指令會因找不到可執行檔而安全降級至原指令或互動 shell 並輸出警告；使用者仍可透過顯式 `--resume-cmd` 指向自訂包裝腳本。
  - 恢復側檔（`<state_dir>/recovery/*.json`）與 `sessions/*.json` 相同，目前不自動 GC，待後續統一實作歷史保留上限策略。
- **Verification**:
  - **Unit tests**：OSC 7 / OSC 7577 串流解析（1-byte 切割、BEL/ST、percent-decode、UTF-8、超長/未閉合防護、SHA-256 MAC 與 base64 argv）、`validate_recovery_plan`（內建 adapter resume、shell 注入拒擋、不存在可執行檔拒擋、失效目錄降級、手動終止排除、重複啟動與多代譜系保護）、`RecoveryStore` 原子讀寫與重啟對帳、OpenRPC 26 方法 schema 完整性。
  - **Integration tests（`crates/wells-cli/tests/recovery_cli.rs` + `TestSandbox`）**：daemon 崩潰後以 `last_cwd` + OSC 7/7577 重建、刪除目錄後安全降級並回報警告、`wells kill` 手動終止絕不復活、惡意/無效 OSC 7577 與失效 `--resume-cmd` 拒擋且零 payload 執行、並發與連續 `wells recover` 零重複啟動。
