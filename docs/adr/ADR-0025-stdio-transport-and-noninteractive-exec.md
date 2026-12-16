# ADR-0025: 受信任標準輸入輸出傳輸與非互動命令執行（F45）

- **Status**: Accepted
- **Date**: 2026-12-16
- **Related Features**: `F45`（擴充 `F14` / `ADR-0009`、`F43` / `ADR-0024`、`ADR-0008`，並為 `F46` 跨機器檔案工作流提供底層二進位串流傳輸基礎）

## Context

`F14`（`ADR-0009`）與 `F43`（`ADR-0024`）透過 OpenSSH Unix Domain Socket 轉發（`ssh -N -L`）管理遠端 `wells` Daemon 與互動式 PTY Session。然而許多自動化、Agent 工具鏈與即將實作的跨機器檔案傳輸（`F46`）場景需要另一種根本不同的執行模型：

1. **無 PTY 的精確標準串流語義**：PTY 會進行行規律轉換（例如 `\n` -> `\r\n`）、將 `stdout` 與 `stderr` 合併為單一終端輸出流，並可能破壞二進位位元組流或導致工具因 `isatty(0) == true` 改變輸出格式。非互動命令必須完全不配置 PTY，精確保留獨立的 `stdin`、`stdout`、`stderr` 二進位位元組流與遠端退出碼／終止訊號。
2. **受信任的任意標準輸入輸出傳輸命令**：並非所有遠端環境皆開放 Unix Socket 轉發或僅使用預設 `ssh`；使用者常需透過受信任的連線命令（例如 `ssh -T ... wells transport stdio`、`docker exec -i <ctr> wells transport stdio`、`kubectl exec -i <pod> -- wells transport stdio` 或本機測試橋接）以純 `stdin`/`stdout` 管道承載 `wells` 傳輸協議。
3. **跨程序安全性、大流量防死鎖與失敗診斷**：
   - 連線命令必須嚴格驗證為顯式 `argv` 向量，絕不經由 `sh -c` 執行未受信任字串。
   - 雙向多 MB 串流（`stdin` 寫入同時讀取 `stdout` 與 `stderr`）不可因單一管道滿載而死鎖。
   - 連線建立前必須執行明確的版本握手，於協議主版本不相容或遠端輸出非協議文字（如 shell MOTD / 錯誤訊息）時立即拒絕執行任何命令。
   - 取消、逾時或連線意外中斷時，本機傳輸子進程與遠端工作子進程皆須透過獨立 process group（`process_group(0)` + `killpg`）徹底清理，保證零孤兒進程。

## Options Considered

1. **直接透過遠端 `wells-core` Daemon JSON-RPC 新增 `exec` 方法（經由 `-L` Unix Socket 轉發）**：
   - 優點：複用既有 NDJSON JSON-RPC 通道。
   - 缺點：JSON-RPC NDJSON 須對任意二進位做 Base64 編碼（增加 33% 膨脹與解析成本），且強依賴遠端已常駐 Daemon 與 SSH Unix Socket 轉發，無法直接透過 `docker exec -i` / `kubectl exec -i` 等純 stdio 連線命令獨立運作。
2. **獨立的長度前綴二進位多工 Stdio 傳輸協議（`wells transport stdio` + `wells exec`）**：
   - 優點：零新外部 crate、不更動既有 `wells-protocol` JSON-RPC 協議、資料訊框直接傳輸原始位元組（零 Base64 開銷、完整保留 NUL 與非 UTF-8 位元組）、天然支援任何受信任 stdio 連線命令與 SSH `-T` 預設連線、可由 `F46` 直接複用作為跨機器檔案串流傳輸通道。
   - 缺點：需獨立設計與測試訊框編解碼、握手、背壓與取消生命週期。

## Decision

### 1. 受信任連線命令配置與驗證（`MachineConfig.transport_command`）

- 在 `crates/wells-core/src/machine.rs` 的 `MachineConfig` 以向後相容方式新增選填欄位：
  ```rust
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub transport_command: Option<Vec<String>>,
  ```
- 既有 `machines.json` 與所有呼叫 `MachineConfig::new(...)` 的程式碼無須更動即可相容反序列化。
- `validate_transport_command(argv: &[String])` 嚴格檢查：
  - `argv` 不可為空，且數量上限為 `MAX_TRANSPORT_ARGV_LEN`（256）；
  - `argv[0]`（可執行檔）不可為空或純空白、不可包含控制字元／換行／NUL、不可為 `-` 開頭之選項；
  - 所有參數不可包含 NUL 位元組且單一參數長度不超過上限（32 KiB）；
  - 永遠直接以 `tokio::process::Command::new(&argv[0]).args(&argv[1..])` 啟動，**絕不透過 `sh -c` 執行**。
- 當 CLI 以單一字串傳入 `--transport-cmd`（非重複旗標）時，先檢查是否包含不安全 shell 中繼字元（`; | & $ ( ) \` > <`），再使用既有安全分詞器 `parse_command_tokens` 拆分為 `argv` 並通過 `validate_transport_command`。
- 若機器未設定自訂 `transport_command`，`build_machine_transport_command(config, timeout)` 自動產生安全的 OpenSSH 非 PTY 連線命令：
  `ssh -T -o ConnectTimeout=<N> -o ServerAliveInterval=10 -o ServerAliveCountMax=2 -o BatchMode=yes -o StrictHostKeyChecking=yes [-p <port>] [extra_ssh_args...] -- <host> wells transport stdio`
  （強制 `-T` 停用遠端 PTY 並延續 `ADR-0024` 絕不關閉主機金鑰檢查之紅線）。

### 2. 長度前綴二進位多工 Stdio 傳輸協議（`crates/wells-core/src/transport.rs`）

- 協議版本常數：`TRANSPORT_PROTOCOL_VERSION = "1.0.0"`（主版本號不同視為不相容）。
- 訊框上限：`MAX_FRAME_PAYLOAD_BYTES = 256 * 1024`（256 KiB），串流分塊預設 `DEFAULT_STREAM_CHUNK_BYTES = 64 * 1024`（64 KiB）。
- 每一訊框均採用固定 **9-byte 標頭** + 原始載荷：
  `[magic: 4 bytes "WLTR"][tag: u8][payload_len: u32 big-endian][payload: payload_len bytes]`
  - 檢查 4-byte Magic 能在讀取第一個標頭時立即辨識遠端 shell banner / MOTD / 錯誤輸出並回報結構化錯誤，避免誤把純文字當成超大長度或無限等待。
  - 在配置任何載荷緩衝區前即先檢查 `payload_len <= MAX_FRAME_PAYLOAD_BYTES`，防範惡意或損毀串流造成 OOM。
- 訊框類型：
  - `0x01 Hello`（JSON：`protocol_version`, `binary_version`）
  - `0x02 HelloAck`（JSON：`protocol_version`, `binary_version`, `compatible`, `message`）
  - `0x03 ExecStart`（JSON：`argv`, `cwd`, `env`）
  - `0x04 StdinChunk`（原始二進位 bytes）
  - `0x05 StdinEof`（必須為 0 bytes）
  - `0x06 StdoutChunk`（原始二進位 bytes）
  - `0x07 StderrChunk`（原始二進位 bytes）
  - `0x08 Cancel`（空載荷或 JSON `{ "grace_ms": ... }`）
  - `0x09 ExecExit`（JSON：`exit_code`, `signal`, `cancelled`）
  - `0x0A Error`（JSON：`code`, `message`）

### 3. 版本握手、並發防死鎖與零孤兒取消機制

- **版本握手**：連線開啟後客戶端立即送出 `Hello`；伺服端驗證主版本號相容性並回覆 `HelloAck`。任一方偵測到主版本不合或 `compatible == false` 即立即回報 `TransportError::VersionMismatch { local, remote, message }`，**絕不送出或執行 `ExecStart`**。
- **無 PTY 非互動執行**：本機與遠端伺服端皆使用 `tokio::process::Command` 搭配 `Stdio::piped()`（`stdin`/`stdout`/`stderr` 全部分離，絕不開啟 PTY），並以 `process_group(0)` 將子進程置於獨立進程群組。
- **大流量防死鎖管線**：
  - 客戶端與伺服端皆將 `stdin` 寫入、傳輸寫入、`stdout` 讀取、`stderr` 讀取拆分為獨立並發任務並搭配有界通道（bounded `mpsc`）提供背壓；
  - 傳輸子進程自身的 `stderr` 由背景任務持續汲取至有界診斷緩衝區（64 KiB），避免遠端診斷輸出塞滿管道；
  - 伺服端保證在所有 `stdout`/`stderr` 管道讀取完畢並送出所有資料訊框後，才送出 `ExecExit` 並完整 `flush()`。
- **取消、逾時與中斷清理**：
  - 客戶端在逾時或收到 `SIGINT`/`SIGTERM`/取消訊號時停止 `stdin` 泵浦、發送 `Cancel` 訊框並等待寬限期回收 `ExecExit`；寬限屆滿仍未結束則以 `killpg(-pid, SIGTERM)` -> `SIGKILL` 終止傳輸子進程群組。
  - 伺服端收到 `Cancel` 訊框或偵測到傳輸管道 EOF / 寫入中斷時，立即關閉子進程 `stdin` 並對工作子進程群組執行 `killpg(-pid, SIGTERM)` -> 寬限 -> `SIGKILL`，確保兩端零孤兒進程。

### 4. CLI 介面與退出碼契約（`crates/wells-cli/src/transport.rs`）

- 新增 `wells transport stdio`：在標準輸入輸出執行傳輸伺服端（所有非協議錯誤僅寫入 `stderr`）。
- 新增 `wells exec [--machine <alias> | --transport-cmd <cmd>...] [--cwd <dir>] [--env <K=V>...] [--timeout-ms <ms>] [--json] -- <command> [args...]`：
  - 未指定 `--machine` / `--transport-cmd`（或指定 `--machine local`）時執行本機無 PTY 命令；
  - 指定 `--machine <alias>` 或 `--transport-cmd` 時透過 `StdioTransportClient` 遠端執行；
  - 一般模式直接透傳原始位元組 `stdin` / `stdout` / `stderr` 且不印出額外雜訊；`--json` 模式輸出結構化執行報告。
  - CLI 退出碼映射：
    - 正常結束：遠端/本機精確退出碼（`code & 0xff`）；
    - 訊號終止：`128 + signal`；
    - 逾時：`124`；
    - 取消：`130`；
    - 版本不相容：`70`（`EXIT_CODE_VERSION_MISMATCH`）；
    - 連線中斷：`71`（`EXIT_CODE_DISCONNECTED`）；
    - 協議錯誤：`72`（`EXIT_CODE_PROTOCOL_ERROR`）；
    - 無效命令參數：`2`。
- 擴充 `wells machine add` 支援選填 `--transport-cmd`（完全向後相容）。

## Consequences

- **Positive**: 提供零 PTY 失真、可承受多 MB 雙向串流、具明確版本握手與零孤兒清理保證的標準輸入輸出傳輸與非互動命令執行基礎設施；零新增外部 crate、不影響 `crates/wells-app/`，且可直接支援 `F46` 跨機器檔案工作流。
- **Trade-offs / Risks**: 單一連線目前專注於單次 `ExecStart` 生命週期（簡單、無跨請求狀態殘留），未來若需要長連線多請求複用可於協議 minor 版本內以新訊框類型擴充而不破壞 `1.0.0` 相容性。
- **Verification**:
  - **Unit tests（`crates/wells-core/src/transport.rs`）**：訊框編解碼往返（含 NUL 與非 UTF-8 原始位元組）、超大訊框拒絕、截斷 EOF 偵測、未知 tag 與非協議文字拒絕、受信任連線命令驗證（空向量、空程式、前導 `-`、NUL、shell 注入、合法 SSH/docker/kubectl）、版本相容矩陣、退出碼與訊號映射、以及 `tokio::io::duplex` 記憶體內完整握手與取消測試。
  - **Integration tests（`crates/wells-cli/tests/transport_cli.rs` + `TestSandbox`）**：
    1. 無 PTY 精確保留二進位與文字 `stdin`、`stdout`、`stderr`、非零退出碼（`42`）與 `isatty(0) == false`（涵蓋本機、直接 `--transport-cmd` 與已註冊 `--machine`）；
    2. 多 MB（6 MiB）雙向大流量串流（同時回傳大流量 `stdout` 與 `stderr`）位元組數與 SHA-256 校驗完全一致且無死鎖；
    3. 忽略 `SIGTERM` 的頑固子進程樹取消／逾時後迅速終止並驗證兩端零孤兒進程；
    4. 遠端回傳不相容主版本 `HelloAck`（如 `2.0.0`）時立即回傳結構化 `version_mismatch` 錯誤（退出碼 `70`）且未執行遠端命令；
    5. 遠端於傳輸中途強制斷線時立即回報 `disconnected` 錯誤（退出碼 `71`）、不卡住且零孤兒進程。
