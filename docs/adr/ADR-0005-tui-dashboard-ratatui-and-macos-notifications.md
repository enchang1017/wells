# ADR-0005: `wells-tui` (`ratatui`) 儀表板與 macOS 原生通知實作策略

- **Status**: Accepted
- **Date**: 2026-12-10
- **Related Features**: `F08`, `F10`, `F12`

## Context
Phase 1（`F00`–`F07`）已完成背景 Daemon、Unix Domain Socket JSON-RPC 2.0、VT100 螢幕引擎、OSC 7501 與互動 `attach`。接下來要補齊三個最直接提升日常實戰體驗的能力：
1. **可視化多工儀表板（`F12`）**：讓開發者在同一個畫面一眼看出哪些 Agent 卡住（`blocked` / `error`）、即時預覽畫面，並一鍵切進互動 `attach` 或送出快速回覆。
2. **macOS 原生通知（`F08`）**：當背景 Agent 進入需要人工介入的狀態時主動通知，但在測試環境與已 attach 狀態下必須零干擾。
3. **Agent Hook 安裝器（`F10`）**：讓 Claude Code 等 Coding Agents 可以無痛、冪等地掛載 `wells report` hooks。

## Options Considered
### A. TUI Dashboard 技術與 Crate 邊界（`F12`）
1. **直接把 TUI 程式碼塞進 `wells-cli`**：
   - 缺點：CLI 二進位與 UI 狀態機耦合，不利於獨立單元測試與未來維護。
2. **新增 `crates/wells-tui`（採用 `ratatui` + 既有 `crossterm`），由 `wells-cli` 掛載 `wells ui`（別名 `wells tui`）**：
   - 優點：Crate 邊界清晰、沿用既有 `crossterm 0.28`、`ratatui::backend::TestBackend` 讓所有版面排序、Attention Inbox 狀態與鍵盤操作都能以毫秒級純記憶體 Unit Test 驗證；且在 Ghostty / iTerm2 / Terminal.app / SSH 下零額外系統依賴立即可用。

### B. macOS 原生通知後端（`F08`）
1. **原生 Cocoa `UNUserNotificationCenter` FFI**：
   - 缺點：在 macOS 上需要 `.app` bundle 與簽章/entitlements，單一 CLI binary 無法直接註冊通知中心。
2. **可抽換 `Notifier` trait + macOS `osascript` (`display notification`) 後端**：
   - 優點：純 CLI binary 在 macOS 上零簽章即可運作、不阻塞 Tokio runtime（背景非同步執行）、嚴格跳脫 AppleScript 字串防止注入，且在單元/整合測試中可注入 `MockNotifier` 與 `WELLS_DISABLE_NOTIFICATIONS=1` 確保零噪音與 100% 可測性。

## Decision
1. 新增 Workspace Crate **`crates/wells-tui`**（依賴 `ratatui`、`crossterm`、`wells-core`、`wells-protocol`），透過既有 Unix Socket RPC（`session.list`、`events.subscribe`、`session.read`、`session.send`、`session.spawn`、`session.kill`、`session.remove` 與 `wells attach` 流程）運作，並由 `wells ui`（alias `tui`）入口啟動。
2. 在 `wells-core` 實作可測試的 **`Notifier` trait + `NotificationDispatcher`**（訂閱 `EventBus`、檢查 `attached_client_count == 0` 抑制已接管 session、per-session cooldown 去重、嚴格尊重 `WELLS_DISABLE_NOTIFICATIONS=1`），macOS 預設實作採 `osascript`。
3. 在 `wells-cli` 提供 **`wells hooks print|install|test`**，對 Claude Code `settings.json` 採原子寫入與保留原設定的冪等 JSON merge。

## Consequences
- **Positive**: `wells` 立刻擁有可實戰的終端視覺介面、macOS 系統提醒與 Claude Code 一鍵掛載，且全部維持高密度單元測試 + 真實整合測試。
- **Trade-offs / Risks**: `osascript` 通知無法自訂點擊後回跳特定終端分頁（點擊跳轉留待 Phase 3 原生 `.app` bundle `F13` 處理）；`ratatui` 新增一組純 Rust 依賴但編譯快速。
- **Verification**:
  - Unit tests：`NotificationDispatcher` 規則/cooldown/AppleScript 字串跳脫、`hooks` 冪等 JSON merge、`wells-tui` reducer + `ratatui::backend::TestBackend` 畫面斷言。
  - Integration tests：`MockNotifier` 驅動真實 daemon 事件、`wells hooks install` + `wells hooks test` 實機端到端、`wells-tui` 連接真實 daemon 同步 mock agent 狀態。
