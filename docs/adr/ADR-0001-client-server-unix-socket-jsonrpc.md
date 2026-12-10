# ADR-0001: Client-Server 分離、Unix Domain Socket 與 JSON-RPC 2.0

- **Status**: Accepted
- **Date**: 2026-12-10
- **Related Features**: `F01`, `F02`, `F06`, `F07`, `F12`, `F13`, `F14`

## Context
`wells` 必須讓 AI coding agents（如 Claude Code、Codex）在關閉終端視窗、detach 或未來切換 TUI / 原生 macOS GUI 時仍持續執行，並讓外部腳本與其他 Agent 以可程式化方式控制 session。

同時在 macOS（Darwin）上，Unix Domain Socket 的 `sockaddr_un.sun_path` 嚴格限制為 **104 bytes**（含 NUL 結尾），且在 multi-threaded Tokio 進程內呼叫 `fork()` 容易觸發 macOS CoreFoundation / allocator 鎖死。

## Options Considered
1. **單進程終端包裝器（類似一般 terminal tab）**：
   - 優點：實作最簡單。
   - 缺點：關閉視窗即終止子進程；無法被多個客戶端或 Agent 共享控制。
2. **背景 Daemon + Unix Domain Socket + NDJSON JSON-RPC 2.0（仿 `herdr-core`）**：
   - 優點：終端生命週期與 UI 完全解耦；支援多客戶端並發、OpenRPC 規格輸出、以及未來直接透過 SSH `-L` 轉發 socket 支援遠端機器。
   - 缺點：需維護 IPC 協議與 daemon 生命週期。
3. **本機 HTTP / gRPC**：
   - 優點：生態豐富。
   - 缺點：需處理 port 衝突與本機認證；Unix socket 靠檔案權限 `0700` 天然達成使用者隔離。

## Decision
1. 採 **Client-Server 分離架構**：背景常駐 `wells-core` 管理所有 PTY、VT 狀態與事件；`wells-cli` 與未來 `wells-tui` / `wells-app` 全部作為 socket client。
2. 通訊協定採用 **Unix Domain Socket + NDJSON framing + JSON-RPC 2.0**，並提供 OpenRPC schema（`wells schema`）。
3. macOS 預設 socket 路徑固定使用短路徑 `/tmp/wells-<uid>/daemon.sock`（目錄權限 `0700`，保證遠低於 104 bytes），並允許透過 `WELLS_SOCKET` 覆寫。
4. Daemon 背景啟動採 **re-exec (`Command::new(current_exe)` + `process_group(0)` / `setsid`)**，禁止在多執行緒環境內直接 `fork()`。

## Consequences
- **Positive**: 客戶端（CLI / Agent / TUI / GPUI）共享同一份穩定合約，測試可直接針對 Unix socket 驅動。
- **Trade-offs / Risks**: 需處理異常崩潰後殘留的 stale socket，以及 attach 串流與一般 RPC 共用連線的設計。
- **Verification**:
  - Unit tests：驗證 macOS 104-byte socket 路徑檢查、JSON-RPC 2.0 編解碼與錯誤碼。
  - Integration tests：實機 Unix socket 並發連線、stale socket 復原、`server start/stop/status` 與零殘留檢查。
