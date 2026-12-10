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
   - **Machine Registry**（儲存於 `<state_dir>/machines.json`，原子寫入）：記錄每台註冊機器的 `alias`（預設由 `user@host` 推導，拒絕保留字 `local` 與不合法字元）、`host`（`user@host`）、`remote_socket`、`local_socket`（預設 `<socket_parent>/m-<alias>.sock`，強制驗證 `< 104` bytes），以及可選 `port` / 額外 SSH 參數。
   - **Target 語法解析 (`MachineTarget`)**：支援 `machine:session`（如 `prod:worker-1`、`local:dev`）與無前綴本機目標（`worker-1` -> `local`）；嚴格驗證空 machine 或空 session。
   - **SSH Forwarding Builder & Reconnect Backoff**：
     - 純函式組裝 `ssh -N -o ExitOnForwardFailure=yes -o ServerAliveInterval=15 -o ServerAliveCountMax=3 -o BatchMode=yes -o StreamLocalBindUnlink=yes -L <local.sock>:<remote.sock> <user@host>`（可附加 `-p <port>`）。
     - 指數退避（`ReconnectBackoff`：起始、倍率、上限與健康穩定後重置）搭配 `MachineTunnelMonitor` 健康探測（使用既有的 `probe_daemon` / `server.ping` 追蹤 `Online` / `Offline` / `Connecting` 狀態轉換）。
2. **CLI 整合（`wells machine`、`wells ls`、`wells attach`）**：
   - 新增 `wells machine add <user@host> [--name ALIAS] [--remote-socket PATH] [--local-socket PATH] [--port PORT]`、`wells machine ls [--json]`、`wells machine rm <ALIAS>`。
   - `wells ls` 聚合本機（`local`）與所有已註冊遠端機器的 sessions，新增 `MACHINE` 欄位（並在 `--json` 的每個 session 附帶 `"machine"` 欄位）；單台遠端離線時優雅降級，不影響本機與其他健康機器顯示。
   - `wells attach <machine:session>`（以及 `read` / `send` / `wait` / `kill` / `rm` 共用目標路由解析）透明導向對應機器的本機 socket。

## Consequences
- **Positive**: 零新外部 crate、零破壞性協議變更、完全複用既有 `DaemonClient` 與 `AttachClient`，且可在 macOS CI 離線環境完整測試多 Daemon 聯邦路由與斷線復原。
- **Trade-offs / Risks**: 實際遠端連線依賴系統 `ssh`（OpenSSH >= 6.7 支援 Unix socket forwarding）；若本機目錄過長可能觸及 104-byte 限制，因此統一在註冊與建置指令時強制呼叫 `validate_socket_path`。
- **Verification**:
  - **Unit tests（低成本）**：`machine:session` 目標解析、別名驗證與推導、SSH 指令參數組裝與 104-byte socket 檢查、指數退避計算與重置、Machine Registry 原子讀寫與重複別名檢查。
  - **Integration tests（真實多 Daemon 聯邦）**：於兩個以上隔離 `TestSandbox` 啟動獨立 `DaemonServer` 並註冊不同 machine alias，驗證 `wells machine add/ls/rm`、`wells ls` 跨機聚合與 `MACHINE` 欄、`wells attach remote:session` 真實 PTY 路由與 `Ctrl+\` detach，以及單台遠端 Daemon 離線/重啟後的健康監控與自動重連（全程事件/條件驅動等待，禁止裸 `sleep`、不碰 `~/.ssh`）。
