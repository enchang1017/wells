# ADR-0026: 跨機器檔案工作流：安全讀寫、預覽、精準替換與遠端附件暫存（F46）

- **Status**: Accepted
- **Date**: 2026-12-16
- **Related Features**: `F46`（建構於 `F45` / `ADR-0025` 受信任標準輸入輸出傳輸與 `F32` / `ADR-0018` 媒體貼上之上）

## Context

`F45`（`ADR-0025`）建立了無 PTY、長度前綴二進位多工的標準輸入輸出傳輸通道（`wells transport stdio` / `StdioTransportClient`），讓 `wells` 可經由 SSH `-T`、`docker exec -i`、`kubectl exec -i` 或任何受信任連線命令跨機器交換原始二進位串流。同時 `F32`（`ADR-0018`）支援了本機終端的圖片與檔案安全貼上，但跨機器場景仍存在四大缺口：

1. **缺乏安全且一致的跨機器檔案讀寫原語**：直接拼接遠端 shell 命令（如 `cat` / `sed` / `base64`）容易遭受字元跳脫錯誤、行尾轉換、部分寫入（half-written file）與競態覆寫破壞。
2. **覆寫前缺少可驗證預覽與樂觀併發保護**：Agent 或使用者先讀取或預覽檔案後，若遠端來源檔案在寫入前已被其他行程修改，盲目覆寫會靜默遺失外部變更；必須透過內容 SHA-256 快照（`--expected-sha256`）偵測 `SourceChanged` 並立即中止。
3. **跨機器路徑與替換目標容易產生歧義**：相對路徑（未指定明確 `--cwd`）、未展開 `~`、目錄結尾斜線、含 `..` 路徑遍歷或 NUL/控制字元在遠端環境容易誤寫錯誤檔案；精準替換（`replace`）若命中 0 筆或多重命中卻未顯式指定 `--all`，必須安全中止而非靜默修改。
4. **遠端終端無法直接讀取本機暫存附件**：`F32` 將本機檔案路徑貼入終端，但當目標 session 位於遠端機器時，遠端程式無法存取本機檔案系統；需要將本機圖片或檔案安全串流暫存至目標機器的私有目錄（`0700` 目錄、`0600` 檔案、檔名消毒與大小上限），回傳遠端路徑與 POSIX shell 跳脫字串，並可選擇透過 `session.deliver` 投遞貼上。

## Options Considered

1. **在客戶端透過 `wells exec` 呼叫遠端 shell / Python 腳本或再次 `spawn` 遠端 `wells file` 子進程**：
   - 優點：無須擴充 `transport.rs` 訊框類型。
   - 缺點：依賴遠端 `$PATH` 中存在 `wells` 或 `python3`（在自訂二進位路徑或隔離沙盒環境容易失敗），且無法在遠端傳輸連線中斷當下由傳輸層直接回收暫存檔與回傳結構化錯誤（如 `SourceChanged`、`AmbiguousMatch`、`AttachmentTooLarge`）。
2. **在 `ADR-0025` 既有二進位 Stdio 傳輸協議內進行向後相容 minor 擴充（`1.0.0` -> `1.1.0`），由 `wells transport stdio` 進程直接內建處理檔案工作流訊框**：
   - 優點：
     - 零新外部 crate、不更動 `wells-protocol` Daemon JSON-RPC、不碰觸 `crates/wells-app/`；
     - 完整維持 `ADR-0025` 主版本 `1` 相容性（`1.0.0` 與 `1.1.0` 仍可互通 `wells exec`），並於連線舊版 `1.0.0` 端點時明確偵測能力不足；
     - 複用既有原始二進位串流訊框（`StdinChunk` / `StdinEof` / `StdoutChunk`），零 Base64 膨脹、支援任意二進位與多 MB 串流；
     - 遠端檔案寫入與附件暫存完全在 `wells transport stdio` 進程內由 RAII `AtomicTempFile` 守護，只要傳輸中斷、未收到 `StdinEof`、逾時、取消、校驗不符、超過大小上限或 `rename` 失敗，立即刪除隱藏暫存檔（`.wells-tmp-*`），嚴格保證**零半份檔案與零殘留暫存檔**。
   - 缺點：需於 `transport.rs` 增加兩個訊框標籤並同步維護遠端檔案錯誤結構。

## Decision

### 1. 向後相容的傳輸協議 Minor 擴充（`1.0.0` -> `1.1.0`）

- 將 `TRANSPORT_PROTOCOL_VERSION` 升級為 `"1.1.0"`（主版本維持 `1`，既有 `1.0.0` 的 `ExecStart` 流程完全相容）。
- 於 `crates/wells-core/src/transport.rs` 的 `FrameTag` 新增兩個訊框類型：
  - `0x0B FileOpStart`（JSON：`FileOpRequest`，支援 `Read`、`Write`、`Replace`、`StageAttachment`）
  - `0x0C FileOpResult`（JSON：`FileOpResponse`，承載成功結果或結構化 `FileRemoteError`）
- 檔案位元組流直接複用既有原始二進位訊框：
  - 上傳（`Write` / `Send` / `StageAttachment`）：客戶端以 64 KiB 分塊送出 `StdinChunk`，完整送畢後送出 `StdinEof`；
  - 下載（`Read`）：伺服端以 64 KiB 分塊送出 `StdoutChunk`，最後送出 `FileOpResult` 中繼資料。
- 客戶端在發送 `FileOpStart` 前檢查 `remote_hello.protocol_version` 之 minor 版本（須 `>= 1`），若遠端仍為 `1.0.0` 則立即回報明確升級提示。

### 2. 純邏輯驗證、流式 SHA-256、原子寫入與樂觀併發（`crates/wells-core/src/files.rs`）

- **流式純 Rust SHA-256（`Sha256Hasher`）**：擴充 `osc_recovery.rs` 既有 RFC 6234 純 Rust SHA-256 為增量串流 `Sha256Hasher`（`update` / `finalize` / `finalize_hex`），讓大檔雜湊與傳輸驗證維持 O(1) 記憶體，零新依賴。
- **路徑安全驗證（`validate_file_path`）**：
  - 強制要求明確無歧義的絕對路徑（或同時提供明確絕對 `--cwd` 搭配無遍歷相對路徑）；
  - 拒絕空路徑、純空白、NUL 或控制字元、未展開 `~` 路徑、以 `/` 結尾之目錄路徑、根目錄 `/`、`.` / `..` 元件（回傳 `FileWorkflowError::AmbiguousPath`）。
- **原子寫入與零半份檔案保證（`AtomicTempFile`）**：
  - 所有寫入（`write`、`send`、`replace`、`stage-attachment`）皆先建立同目錄隱藏暫存檔 `.wells-tmp-<pid>-<seq>-<nonce>`（`O_CREAT | O_EXCL`）；
  - 透過 RAII `Drop` 守衛：任何寫入錯誤、串流中斷（未達 `StdinEof`）、`Cancel`、SHA-256 校驗不符、超過大小上限、`SourceChanged` 或 `rename` 失敗（如目標為目錄／無權限），皆立即移除 `.wells-tmp-*`，目標原檔絲毫不受影響；
  - 寫入完成後強制執行 `file.sync_all()`、最終併發重檢與原子 `fs::rename()`，並對父目錄執行 `sync_all()`。
- **覆寫預覽（`OverwritePreview`）**：
  - `--preview` 不建立暫存檔且不更動目標檔案；回傳目標是否存在、現有與新內容的 `sha256`、`size`、`bytes_delta`、`unchanged`、`is_binary`，並為 UTF-8 文字檔產生精簡統一差異片段（`diff`）。
- **來源變更樂觀併發保護（`SourceChanged`）**：
  - 提供 `--expected-sha256 <hex>`（嚴格驗證 64 字元十六進位）時，寫入前與原子 `rename` 前雙重比對目標現況 SHA-256；若檔案不存在或雜湊不符，立即中止並回傳 `FileWorkflowError::SourceChanged { path, expected, actual }`；
  - `replace` 亦於讀取與寫入提交間重檢目標 SHA-256，防止讀寫視窗內的外部修改被靜默覆寫；
  - `send` 覆寫既有檔案時須顯式提供 `--expected-sha256` 或 `--force`（否則中止並提示先執行 `--preview`）；`write` 支援 `--create-only` 防止覆寫既有檔案。
- **精準替換（`apply_exact_replace`）**：
  - 拒絕空 `--old`（`InvalidInput`）、拒絕非 UTF-8 二進位檔（`InvalidUtf8`）；
  - 0 筆命中回傳 `TargetNotFound`，多筆命中且未指定 `--all` 回傳 `AmbiguousMatch { path, count }`；
  - 支援 `--preview` 僅輸出替換筆數與差異預覽。
- **遠端附件安全暫存（`stage-attachment`）**：
  - 預設大小上限 `DEFAULT_ATTACHMENT_MAX_BYTES = 16 MiB`（可由 `--max-bytes` 覆寫），客戶端與伺服端雙重強制執行，超限立即中止且零遠端暫存殘留；
  - 檔名消毒（`sanitize_attachment_filename`）拒絕路徑分隔符、`.`、`..`、控制字元與 NUL，移除不安全字元並保留副檔名；
  - 遠端建立 `<state_dir>/attachments/`（權限 `0700`）與唯一暫存檔（權限 `0600`），回傳遠端絕對路徑與相容 `F32` 規則之 POSIX `shell_escape_path`；
  - 當指定 `--paste --session <target>` 時，透過既有 `session.deliver`（`no_enter: true`）安全貼入目標 session 的終端輸入。

### 3. CLI 介面（`crates/wells-cli/src/files.rs`）

新增頂層 `wells file` 子命令群組（均支援 `--machine <alias>`、`--transport-cmd <cmd>...`、本機直連、`--timeout-ms` 與 `--json`）：

- `wells file read [--machine <m>] [--cwd <dir>] [--offset N] [--limit N] [--json] <path>`
- `wells file send <local-src> <dest-path> [--machine <m>] [--cwd <dir>] [--preview] [--expected-sha256 <hex>] [--force] [--create-parents] [--json]`
- `wells file write <path> [--machine <m>] [--cwd <dir>] [--content <str> | --from-file <f>] [--preview] [--expected-sha256 <hex>] [--create-only] [--create-parents] [--json]`
- `wells file replace <path> --old <exact> --new <replacement> [--machine <m>] [--cwd <dir>] [--expected-sha256 <hex>] [--preview] [--all] [--json]`
- `wells file stage-attachment <local-file> [--machine <m>] [--session <target>] [--paste] [--max-bytes <n>] [--json]`

## Consequences

- **Positive**: 提供一致、可預覽、具備樂觀併發保護與零半份檔案保證的本機與跨機器檔案讀／傳／寫／精準替換與遠端附件暫存工作流；零新增外部依賴、不更動 `crates/wells-app/`，且完全複用 `F45` 的二進位安全傳輸與零孤兒清理機制。
- **Trade-offs / Risks**: 跨進程原子 `rename` 前的 SHA-256 重檢大幅縮窄但無法在標準 POSIX 檔案系統上消除微秒級外部硬體併發（除非使用協作鎖），因此以明確的 `SourceChanged` 樂觀驗證 + 原子替換作為兼顧相容性與可靠性的最佳方案；對超大文字檔（> 2 MiB）的 `--preview` 僅輸出大小與 SHA-256 摘要而略過行級 diff，避免記憶體膨脹。
- **Verification**:
  - **Unit tests（`crates/wells-core/src/files.rs` + `osc_recovery.rs`）**：流式 `Sha256Hasher` 任意分塊一致性、路徑驗證（空/空白/NUL/`~`/`..`/目錄結尾/相對路徑/顯式 `--cwd`）、`expected_sha256` 驗證、精準替換（單筆/0 筆/多筆歧義/`--all`/空 `--old`/差異預覽）、樂觀併發（`SourceChanged` / `--create-only`）、原子寫入失敗清理（目標為目錄、串流中斷無 `StdinEof`、校驗不符 -> 原檔完好且零 `.wells-tmp-*`）、附件檔名消毒與大小上限、`tokio::io::duplex` 記憶體內跨端協議往返與中斷測試。
  - **Integration tests（`crates/wells-cli/tests/file_workflow_cli.rs` + `TestSandbox`）**：透過真實 `--machine` 與 `--transport-cmd` 連接 `wells transport stdio`（零真實網路）驗證：
    1. `write` -> `read --json`（取得 `sha256`）-> `replace --preview --json`（確認差異預覽且原檔未改）-> `replace --expected-sha256` 完整工作流；
    2. 來源已變更中止（讀取 `sha256` -> 外部修改原檔 -> 帶舊 `sha256` 呼叫 `write` 與 `replace` -> 回傳非零退出碼與結構化 `source_changed`、保留外部修改、零 `.wells-tmp-*`）；
    3. 路徑不明與失敗／中斷傳輸零半份檔案（歧義路徑拒絕、寫入至目錄失敗、傳輸中途斷線 -> 原檔完好、零 `.wells-tmp-*`）；
    4. 二進位 `send` 逐位元組 SHA-256 驗證 + `stage-attachment` 本機 PNG 遠端私有 `0600` 暫存驗證（含 `--paste --session` 投遞）+ 超大附件拒絕且零遠端暫存殘留。
