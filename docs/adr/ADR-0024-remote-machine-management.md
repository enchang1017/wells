# ADR-0024: 遠端機器管理介面：SSH 設定探索、可驗證登入、重新命名、相容性檢查與安全升級（F43）

- **Status**: Accepted
- **Date**: 2026-12-16
- **Related Features**: `F43`（擴充 `F14` / `ADR-0009`、`ADR-0008`、`ADR-0019`）

## Context
`F14`（`ADR-0009`）建立了基於 OpenSSH Unix Domain Socket 轉發（`ssh -N -L`）的 client-side `MachineRegistry` 與跨機聯邦路由（`wells ls` / `wells attach <machine>:<session>`）。然而日常管理多台遠端主機時仍缺少關鍵操作介面與安全防線：

1. **手動輸入 SSH 目標繁瑣**：開發者通常已在 `~/.ssh/config`（及其 `Include` 子檔）維護好 `Host`、`HostName`、`User`、`Port`、`IdentityFile`、`ProxyJump`，卻無法直接探索與選取匯入。
2. **連線失敗缺乏結構化分類**：當遠端離線、DNS 失敗、認證失敗、使用者取消登入或發生 **OpenSSH 主機身分變更（`REMOTE HOST IDENTIFICATION HAS CHANGED`）** 時，若僅呈現模糊錯誤，不僅難以除錯，也可能造成不安全的自動忽略風險。
3. **缺少重新命名、相容性檢查與遠端升級流程**：重新命名需原子更新本機設定與預設 socket 路徑且不中斷遠端工作；跨機前後端版本差異需依循 `ADR-0008` 區分相容、建議升級與不安全協議不匹配；遠端升級必須先預覽（`--dry-run`）並嚴格驗證指令安全性，絕不可執行來自遠端 stdout/stderr 的未受信任內容。
4. **移除機器的非破壞性邊界**：`wells machine remove` / `rm` 僅解除本機註冊並關閉本機轉發隧道，**絕對不可**向遠端 daemon 發送 `session.kill` 或 `server.stop`。

## Options Considered
1. **在 `wells-core` 引入第三方 SSH library（如 `russh` / `libssh2`）重寫認證與設定解析**：
   - 優點：不依賴外部 `ssh` binary。
   - 缺點：需維護完整 OpenSSH `ssh_config` / `known_hosts` / `ProxyJump` / SSH Agent / FIDO2 硬體金鑰相容性，攻擊面與依賴成本極高，且背離 `ADR-0009` 複用系統 OpenSSH 的設計。
2. **純 Rust `~/.ssh/config` 探索解析器 + 系統 OpenSSH 結構化封裝 + 獨立 `machine_mgmt` 模組**：
   - 優點：零新外部 crate、零破壞性 IPC 協議變更；SSH 設定解析、錯誤分類、相容性矩陣、升級計畫驗證與別名重新命名皆為純函式，可用高密度 Unit Tests 毫秒級窮舉；跨進程流程透過 `TestSandbox` + 離線 stub `ssh`（零真實網路、不碰 `~/.ssh`）端對端驗證。
   - 缺點：OpenSSH 錯誤分類仰賴標準錯誤訊息特徵比對，需覆蓋常見 OpenSSH 輸出變體並保留原始診斷訊息。

## Decision
1. **模組邊界（不更動 `crates/wells-app/`，不破壞既有 `wells-protocol` / `MachineConfig` 介面）**：
   - 在 `crates/wells-core/src/machine.rs` 增補 `MachineRegistry::rename`（原子驗證、預設 `m-<alias>.sock` 路徑同步更新、自訂 `local_socket` 保留與欄位完整性保護）。
   - 新增獨立模組 `crates/wells-core/src/machine_mgmt.rs`（於 `crates/wells-core/src/lib.rs` 公開 re-export），承載 F43 的純邏輯與遠端管理流程：
     - **SSH Config Discovery**：
       - `parse_ssh_config(input: &str) -> Vec<SshConfigHost>`（零 I/O 純函式）與 `discover_ssh_hosts(path: &Path)`（支援 `WELLS_SSH_CONFIG` 環境變數覆寫、有界深度 `MAX_SSH_INCLUDE_DEPTH = 8` 與 canonicalized 循環防呆之 `Include` 解析）。
       - 支援 `Host`（自動略過含 `*`、`?` 或 `!` 否定萬用字元以及不安全前導 `-` 名稱）、`HostName`、`User`、`Port`、`IdentityFile`、`ProxyJump`、`Match` 區段隔離、`#` 註解、雙引號值、`=` 與空白分隔、重複 alias 遵循 OpenSSH first-match-wins（`IdentityFile` 則去重累加）。
     - **SSH 錯誤結構化分類（`classify_ssh_failure` -> `SshFailureKind`）**：
       - 明確區分 `Offline`、`HostKeyChanged { fingerprint_hint, message }`、`AuthRequired`、`Cancelled`、`Timeout`、`Other`。
       - **安全紅線**：絕不傳遞 `StrictHostKeyChecking=no` 或 `UserKnownHostsFile=/dev/null`；偵測到 `HostKeyChanged` 一律立即中止登入、檢查或升級，並回報指紋提示供使用者自行核對。
     - **可驗證登入與安全取消（`login_machine` / `wells machine login <name>`）**：
       - 執行 SSH 探測子進程一律置於獨立 process group（`process_group(0)`），支援明確取消通道 / `SIGINT` / `SIGTERM` / 超時；取消時以 `killpg(-pid, SIGTERM)` 並在寬限後升級 `SIGKILL`，保證**零孤兒 SSH 進程**且不改動或損毀 `machines.json`。
       - 探測成功後透明建立並驗證本機轉發隧道（除非指定 `--no-tunnel`），回傳結構化 `LoginReport`（`connected` / `offline` / `host_key_changed` / `auth_required` / `cancelled` / `timeout`）。
     - **相容性檢查（`evaluate_remote_compatibility` / `check_machine_compatibility` / `wells machine check <name>`）**：
       - 比對本機與遠端 `protocol_version`、`server_version`、`binary_version`（沿用 `ADR-0008`：舊版 daemon 省略 `binary_version` 時回退至 `server_version`）。
       - 結構化輸出 `CompatibilityReport`：`compatible`、`upgrade_recommended`（同 protocol major 但 minor/patch 或 binary 版本不同）、`incompatible_protocol`（protocol major 不同或無效）、`remote_daemon_offline`、`host_key_changed`、`unreachable`。
     - **安全遠端升級（`build_upgrade_plan` / `upgrade_machine` / `wells machine upgrade <name>`）**：
       - 升級前強制執行相容性檢查；若 `host_key_changed` 或 `unreachable` 立即拒絕。
       - 嚴格驗證升級指令（`validate_upgrade_command`）：預設使用受信任內建重啟升級指令，或僅接受使用者顯式提供的 `--upgrade-cmd`（拒絕空字串、控制字元/換行/NUL、過長指令與反引號/`$(` 子 shell 注入），**絕不執行遠端 stdout/stderr 回傳的任何內容**。
       - 支援 `--dry-run` 僅輸出 `UpgradePlan` 預覽；實際升級完成後關閉舊本機隧道並重新驗證遠端版本回報升級後相容狀態。
     - **非破壞性移除（`wells machine rm` 與別名 `wells machine remove`）**：
       - 僅原子移除本機 `machines.json` 記錄並停止本機對應 `wells machine connect` 隧道監督器，絕不對遠端 daemon 發送 `session.kill` 或 `server.stop`，確保遠端執行中的工作完整保留。
2. **CLI 擴充（`crates/wells-cli/src/machine.rs`）**：
   - 新增 `wells machine discover [--ssh-config <path>] [--json]`
   - 擴充 `wells machine add [<host>] [--from-ssh <ssh-alias>] [--ssh-config <path>] [--name <alias>] ...`（完全相容既有 F14 參數）
   - 新增 `wells machine rename <old> <new> [--json]`
   - 新增 `wells machine login <name> [--interactive] [--no-tunnel] [--timeout <secs>] [--json]`
   - 新增 `wells machine check <name> [--timeout <secs>] [--json]`
   - 新增 `wells machine upgrade <name> [--dry-run] [--upgrade-cmd <cmd>] [--force] [--timeout <secs>] [--json]`
   - 為 `wells machine rm` 加上 `remove` alias。

## Consequences
- **Positive**: 完整覆蓋遠端機器從探索匯入、安全登入/取消、重新命名、版本相容性診斷、安全升級到無害移除的完整生命週期；純函式核心可直接供未來 GUI（`wells-app`）無縫呼叫，零新外部依賴、零破壞性協議變更。
- **Trade-offs / Risks**: `Include` 檔案 glob 展開僅實作安全的檔名萬用字元（`*`/`?`），不展開任意複雜 shell 擴展語法；若遠端未安裝標準 `wells` 升級工具，使用者可透過 `--upgrade-cmd` 指定受信任升級流程並先用 `--dry-run` 確認。
- **Verification**:
  - **Unit tests（低成本、高密度）**：`~/.ssh/config` 解析（多主機、萬用/否定略過、引號、註解、`=`/空白、重複 alias、格式錯誤、`Include` 深度與循環防護）、SSH 錯誤分類（離線、DNS、主機身分變更與指紋抽取、認證失敗、取消、逾時）、重新命名驗證與欄位保留、相容性矩陣（精確匹配、minor/binary 差異、protocol major 差異、舊 daemon 空 `binary_version`）、升級計畫與指令安全驗證。
  - **Integration tests（`crates/wells-cli/tests/machine_management_cli.rs` + `TestSandbox` + 離線 stub `ssh`）**：SSH 設定探索 + `--from-ssh` 匯入 + 重新命名、離線機器偵測、主機身分變更拒絕、登入中途取消（零孤兒進程與設定完好）、相容性不匹配 -> `upgrade --dry-run` -> `upgrade` 並重新驗證通過，以及 `wells machine remove` 後遠端 `TestSandbox` daemon 上的運行中 session 仍保持 `ProcessState::Running`。
