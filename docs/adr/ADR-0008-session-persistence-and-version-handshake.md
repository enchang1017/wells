# ADR-0008: Session Metadata 持久化、原子寫入與 CLI/Daemon 版本握手

- **Status**: Accepted
- **Date**: 2026-12-10
- **Related Features**: `F11`

## Context
`wells-core` 目前只在記憶體 registry（`SessionManager`）保存 session 資訊與狀態。一旦 `wells rm` 移除 session、daemon 被 `wells server stop` 關閉、崩潰或被 launchd（ADR-0007）重啟，所有 command、cwd、時間戳、最終 exit code 與狀態轉換歷史都會消失，使用者與上層 Agent 無法事後稽核「這個 agent 何時 blocked、最後怎麼結束」。

同時，使用者以 Homebrew / `cargo install` 升級 `wells` 二進位後，背景 daemon 往往仍是舊版本（尤其 LaunchAgent 常駐時）。目前 `server.status` 只回報 `protocol_version` 與 `server_version`，CLI 從不比對，新舊版本混用時只會出現難以理解的 RPC 錯誤。

限制：
- 不得改變 IPC 傳輸方式（Unix Domain Socket + NDJSON JSON-RPC 2.0，ADR-0001），也不得改變 socket 路徑規則（`sun_path` < 104 bytes）。
- 寫入必須在 crash / 斷電時不產生半寫入的 JSON；讀取端（CLI）可能在 daemon 寫入的同時讀檔。
- daemon 是 Tokio 多執行緒進程，PTY reader / waiter 是獨立 OS thread，持久化不得阻塞或 panic 這些 thread。

## Options Considered
1. **SQLite（`rusqlite`）儲存 session 與事件**：
   - 優點：查詢彈性、交易性。
   - 缺點：新增 C 依賴與 build 成本；事件量低（每 session 數十～數百筆），不划算。
2. **append-only JSONL 事件檔 + 獨立 metadata 檔**：
   - 優點：寫入成本 O(1)。
   - 缺點：兩個檔案需各自維持一致性；crash 時最後一行可能半寫入，讀取端需容錯修補。
3. **每個 session 一個 JSON record 檔，事件附在 record 內，以「temp 檔 + `fsync` + `rename`」原子覆寫（採用）**：
   - 優點：單檔即一致快照；`rename(2)` 在同一 APFS volume 上為原子操作，讀取端永遠只看到完整舊檔或完整新檔；無新依賴（僅 `serde_json`）。
   - 缺點：每個事件需重寫整檔；以事件數上限控制最壞成本。
4. **新增 `session.logs` RPC 讓 CLI 經 daemon 查詢**：
   - 缺點：daemon 未執行或已重啟時無法查詢歷史，違背「exited session 與 audit log 在查詢時仍存在」的目標；且擴大 RPC 介面。
5. **CLI 直接讀取 state dir 中的 record 檔（採用）**：
   - 優點：daemon 停止時仍可查；不改 RPC 方法集合。
   - 缺點：CLI 與 daemon 必須解析出相同的 state dir（兩者皆用 `RuntimePaths`，`WELLS_STATE_DIR` 一致即可）。

## Decision
1. **儲存位置與格式（`wells-core::persist`）**：
   - 路徑：`<state_dir>/sessions/<session_id>.json`（`state_dir` 依 `RuntimePaths`：`WELLS_STATE_DIR` 或 `~/Library/Application Support/wells`）。session ID 僅允許 `[A-Za-z0-9_-]`，否則拒絕寫入，防止路徑穿越。
   - `SessionRecord` 欄位：`schema_version`（目前 `1`）、`id`、`name`、`command`、`cwd`、`created_at_ms`、`process`（最後 `ProcessState`，含 exit code / signal / `exited_at_ms`）、`status`（最後 `AgentStatus`）、`removed_at_ms`、`events`（依時間順序的 audit entries）、`dropped_events`。
   - Audit entry 種類：`spawned`、`status_changed`（`from` / `to` / `app` / `message`）、`exited`（`exit_code` / `signal`）、`removed`、`lost`（daemon 啟動時發現前一個 daemon 未記錄到結束的 session）。「status history」即 `status_changed` entries 的序列。
   - 每個 record 最多保留 `MAX_RECORD_EVENTS = 1000` 筆事件；超過時保留第一筆 `spawned` 與最新事件，丟棄數量累加到 `dropped_events`。
2. **原子寫入**：`write_json_atomic(path, value)`：在同目錄建立 `.<file>.tmp-<pid>-<seq>`，寫入後 `sync_all()`，`rename` 覆蓋目標，最後 best-effort `fsync` 目錄。失敗時刪除 temp 檔並回傳錯誤。讀取端 `read_json` 對不存在回傳 `None`、對損毀 JSON 回傳明確錯誤；掃描目錄時忽略 temp 檔並把損毀檔列為 invalid，不中斷其他 record。
3. **寫入路徑**：`SessionManager` 內所有 `DaemonEvent` 發送點（RPC handler、PTY reader thread、waiter thread）統一經由 `EventSink`：先同步交給 `SessionStore::record_event` 更新記憶體 record 並原子落盤，再廣播到 event bus。持久化錯誤只寫入 daemon stderr（`daemon.log`），絕不讓 daemon 或 PTY thread 失敗。不使用 broadcast 訂閱者落盤，避免 `Lagged` 丟失稽核事件。
4. **daemon 重啟對帳**：`SessionStore::open` 於 daemon 綁定 socket 後執行；凡 `process` 尚未 `exited` 的舊 record，追加 `lost` 事件並把 `process` 設為 `exited`（無 exit code / signal），避免 `wells logs` 永遠顯示 running。
5. **`wells logs <TARGET> [--json]`**：CLI 直接讀取 `<state_dir>/sessions/`，不自動啟動 daemon、不需要 daemon 存活。Target 解析沿用 `resolve_target_in` 規則（exact name → exact ID → unique ID prefix）；同名多筆（舊 session 已移除後重用名稱）時取 `created_at_ms` 最新者。人類可讀輸出列出 metadata（command、cwd、created / exited / removed 時間、exit code）與依時間排序的事件；`--json` 輸出完整 `SessionRecord`。
6. **版本握手**：
   - `ServerStatusResult` 新增 `binary_version`（daemon 的 `CARGO_PKG_VERSION`）。保留 `server_version`（值相同）以維持相容；CLI 端 `binary_version` 以 `#[serde(default)]` 反序列化，舊 daemon 缺欄位時回退比對 `server_version`。OpenRPC schema 同步加入。
   - `wells-core::handshake::check_daemon_version` 為純函式，回傳 `Compatible` / `BinaryMismatch` / `ProtocolMismatch`；`format_version_warning` 產生單行警告，明確寫出兩端版本並建議 `wells server stop && wells server start`。
   - CLI 在所有經 `ensure_running` 的 client 指令、`wells server start`（非 foreground）與 `wells server status` 中，利用既有 `server.status` 回應比對（不增加額外 RPC），不一致時把警告寫到 **stderr**；stdout（含 `--json`）格式不變。版本不一致不阻擋指令執行。
7. **不變更**：IPC 傳輸、socket 路徑規則、RPC 方法集合（仍為 15 個）。

## Consequences
- **Positive**: 已結束 / 已移除 session 的完整生命週期可事後查詢，且不依賴 daemon 存活；升級後殘留舊 daemon 時使用者會立即得到可操作的提示；無新增外部依賴。
- **Trade-offs / Risks**:
  - 每個事件重寫整個 record 檔；以 1000 筆事件上限控制最壞成本（約百 KB 級）。
  - record 檔目前不會自動清除，長期使用會累積；後續可新增保留策略（依數量或天數），屆時以新 ADR 或修訂本 ADR 記錄。
  - `lost` 對帳無法得知真實 exit code，只能標示未知。
- **Verification**:
  - Unit tests：原子 JSON 讀寫（round-trip、覆寫不殘留 temp 檔、不存在回 `None`、損毀檔報錯）、record 事件套用與上限截斷、target 解析（同名取最新）、重啟對帳、時間格式化、版本比對三種結果與警告文字。
  - Integration tests（`TestSandbox`）：真實 daemon 下 session 狀態轉換與結束後 `wells rm`，再 `wells server stop`，`wells logs` 仍依時間順序列出 spawned → status_changed → exited → removed 並含 exit code；`server.status` JSON 含 `binary_version`；以 harness `MockDaemon` 回報不同版本，驗證 CLI stderr 警告格式。

## Amendment（2026-12-18）：build id 與 App 端檢查
- `BINARY_VERSION` 改由 `wells-core/build.rs` 產生：`CARGO_PKG_VERSION` 加上 `+<git short sha>`（例：`0.1.0+000843ef14`）；可用環境變數 `WELLS_BUILD_ID` 覆寫，無 git 時退回純 `CARGO_PKG_VERSION`。原因：crate 版本長期維持 `0.1.0`，舊 daemon 與新 build 比對結果恆為 `Compatible`，握手形同虛設。`parse_semver_triple` 已忽略 `+build`，遠端機器的協定判斷不受影響。
- Wells.app 每次連上 daemon 後呼叫 `server.status`，以 `wells_app::daemon_version::daemon_version_warning` 比對；不一致時在 tab bar 下方顯示常駐琥珀色警告並建議 `wells server stop --force` 後重開 Wells。重新連線時重新評估，一致即清除。不阻擋任何操作。
