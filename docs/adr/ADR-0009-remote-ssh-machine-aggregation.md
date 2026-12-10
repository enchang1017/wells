# ADR-0009: 多機遠端 SSH Unix Socket 轉發與 Federation 路由 (`wells machine`)

- **Status**: Accepted
- **Date**: 2026-12-10
- **Related Features**: `F14`

## Context
開發者常同時在本機 macOS 與多台遠端 Linux/macOS 機器（GPU server、開發機、雲端 VM）執行 Coding Agents。若每台機器各自開 SSH 視窗，會喪失統一的 `wells ls` 檢視與無縫 `wells attach` 體驗。

在 macOS 上需同時滿足三個限制：
1. 所有本機轉發後的 Unix Domain Socket 路徑仍須嚴格小於 macOS **`sockaddr_un.sun_path` 104-byte 上限**。
2. 不應引入複雜的網路明文 TCP port 或自幹 TLS 認證層；應直接複用使用者既有的 OpenSSH（`ssh -N -L local.sock:remote.sock`）加密通道。
3. 自動化整合測試不得真的連網或觸碰 `~/.ssh`，但仍必須真實覆蓋多 Daemon 聯邦查詢、路由與斷線重連健康監測。

## Options Considered
1. **在 `wells-core` 內實作 TCP + mTLS 遠端協議**：
   - 優點：不依賴外部 `ssh` binary。
   - 缺點：需自建憑證簽發/輪換、防火牆開 port 與認證模型，大幅提高攻擊面與維護成本。
2. **Client-Side Machine Registry + OpenSSH Unix Socket Forwarding (`ssh -N -L`) + 統一路由層**：
   - 優點：完全複用既有的 JSON-RPC 2.0 over Unix Socket 協定（零協議破壞）、沿用 OpenSSH 驗證與加密、每台遠端機器對應一個短路徑本機 Unix Socket（`< 104` bytes）；測試時可直接將遠端 alias 指向另一個隔離 `TestSandbox` Daemon Socket，零網路即可 100% 實測多機聚合、路由與重連。
   - 缺點：遠端需執行相容的 `wells-core`，且需自行管理 `ssh` 子進程的斷線指數退避重連與 stale local socket 清理。

## Decision
1. **新增獨立模組 `crates/wells-core/src/machine.rs`（與 CLI `crates/wells-cli/src/machine.rs`）**，避免過度修改既有共用檔案：
   - **Machine Registry**（儲存於 `<state_dir>/machines.json`，原子寫入 `0600`）：記錄每台註冊機器的 `alias`（預設由 `user@host` 推導，拒絕保留字 `local` 與不合法字元）、`host`（`user@host` 或 `host`，嚴格限制 user `[A-Za-z0-9._-]`、host 限 hostname/IPv4/`[IPv6]` 且不可 `-` 開頭，防止 `%h` 注入）、`remote_socket`（必須為絕對路徑且不含 `:` 與控制字元，防止 OpenSSH `-L` 轉成 TCP 轉發）、`local_socket`（預設 `<socket_parent>/m-<alias>.sock`，必須為絕對路徑、不含 `:`、`< 104` bytes，且禁止與本機 daemon socket / PID 檔或其他已註冊機器的 `local_socket` 衝突）。
   - **Target 語法解析 (`MachineTarget` / `resolve_socket_for_target`)**：
     - `local:<session>` 顯式指定本機 daemon。
     - `<alias>:<session>` 當 `<alias>` 存在於 Machine Registry 時導向該遠端機器並保留 `<session>` 內多餘冒號（如 `prod:ns:worker` -> 遠端 `prod` 的 `ns:worker`）。
     - 若冒號前並非 `local` 亦非已註冊的 machine alias，則整串視為本機 session 名稱（保留 F14 之前含冒號本機 session 名稱的相容性）。
   - **SSH Forwarding Builder、安全 Unlink 與透明背景監督器**：
     - 純函式組裝 `ssh -N -o ExitOnForwardFailure=yes -o BatchMode=yes -o ServerAliveInterval=15 -o ServerAliveCountMax=3 -o StreamLocalBindUnlink=yes -L <local.sock>:<remote.sock> -- <user@host>`（可附加 `-p <port>`，並支援 `WELLS_SSH_BIN` 供離線 stub 測試）。
     - 刪除既有 stale `local_socket` 前一律以 `symlink_metadata` 驗證其檔案型態為 Unix Domain Socket 且絕不等於本機 daemon socket，拒絕誤刪一般檔案、符號連結或本機 daemon socket。
     - **透明轉發生命週期**：當 `wells ls`、`attach`、`send`、`read`、`wait`、`kill`、`rm` 目標為已註冊遠端機器且其 `local_socket` 尚未存活時，自動以 macOS re-exec + `process_group(0)` 背景拉起 `wells machine connect <alias> --daemonized`（PID 記於 `<state_dir>/tunnels/<alias>.pid`、日誌記於 `<log_dir>/tunnel-<alias>.log`），由其負責 `ssh -N -L` 啟動、健康檢查與 `ReconnectBackoff` 指數退避自動重連。`wells machine rm <alias>` 時自動停止該機器背景隧道監督器。
2. **CLI 整合（`wells machine`、`wells ls`、`wells attach`）**：
   - 新增 `wells machine add <user@host> [--name ALIAS] [--remote-socket PATH] [--local-socket PATH] [--port PORT]`、`wells machine ls [--json]`、`wells machine rm <ALIAS>`、`wells machine connect <ALIAS>`（前景除錯用；另含隱藏 `--daemonized` 供透明拉起使用）。
   - `wells ls` 並發聚合本機（`local`）與所有已註冊遠端機器的 sessions，新增 `MACHINE` 欄位（並在 `--json` 的每個 session 附帶 `"machine"` 欄位）；單台遠端離線或隧道拉起失敗時優雅降級為 warning，不影響本機與其他健康機器顯示。
   - `wells attach <machine:session>`（以及 `read` / `send` / `wait` / `kill` / `rm` 共用目標路由解析）在遠端 socket 尚未就緒時自動拉起/重連隧道並透明導向目標機器。

## Consequences
- **Positive**: 零新外部 crate、零破壞性協議變更、完全複用既有 `DaemonClient` 與 `AttachClient`，且可在 macOS CI 離線環境完整測試多 Daemon 聯邦路由與斷線復原。
- **Trade-offs / Risks**: 實際遠端連線依賴系統 `ssh`（OpenSSH >= 6.7 支援 Unix socket forwarding）；若本機目錄過長可能觸及 104-byte 限制，因此統一在註冊與建置指令時強制呼叫 `validate_socket_path`。
- **Verification**:
  - **Unit tests（低成本）**：`machine:session` 目標解析、別名驗證與推導、SSH 指令參數組裝與 104-byte socket 檢查、指數退避計算與重置、Machine Registry 原子讀寫與重複別名檢查。
  - **Integration tests（真實多 Daemon 聯邦）**：於兩個以上隔離 `TestSandbox` 啟動獨立 `DaemonServer` 並註冊不同 machine alias，驗證 `wells machine add/ls/rm`、`wells ls` 跨機聚合與 `MACHINE` 欄、`wells attach remote:session` 真實 PTY 路由與 `Ctrl+\` detach，以及單台遠端 Daemon 離線/重啟後的健康監控與自動重連（全程事件/條件驅動等待，禁止裸 `sleep`、不碰 `~/.ssh`）。
