# ADR-0006: 採用官方 GPUI `0.3.0` (`runtime_shaders`) 建置 macOS 原生桌面 App (`wells-app`)

- **Status**: Accepted
- **Date**: 2026-12-10
- **Related Features**: `F13`

## Context
使用者需要一個獨立的 macOS 桌面視窗 App（對標官方 `herdr-app`），具備原生視窗質感、Attention Inbox 側邊欄、分割窗格與即時互動終端機，同時保持 100% 純 Rust 技術棧並與 `wells-core` 背景 Daemon 完全解耦（關閉 App 不會終止任何背景 Agent）。

同時，本機與精簡 macOS 環境通常僅安裝 Xcode Command Line Tools，未安裝完整 `Xcode.app` 與 `xcrun metal` 離線 shader 編譯器。

## Options Considered
1. **官方 Zed `gpui 0.3.0` + `gpui_platform 0.3.0`（啟用 `font-kit` 與 `runtime_shaders`）**：
   - 優點：100% 純 Rust、macOS 原生 AppKit + Metal 120 FPS、與 Zed / `herdr-app` 同款設計語言；`runtime_shaders` 讓 Metal shader 在執行期透過系統 Metal framework 編譯，**無須安裝完整 Xcode.app** 即可在 CLT 與 GitHub Actions `macos-latest` 編譯執行。
   - 缺點：需基於既有 `vt100` 引擎實作終端 cell grid 渲染與鍵盤轉碼。
2. **Tauri v2 + `xterm.js`**：
   - 優點：終端元件開箱即用。
   - 缺點：導入 WebView 與 Node/TS 前端建置管線，偏離 100% 純 Rust 原生架構。
3. **`egui` / `eframe`**：
   - 優點：編譯快。
   - 缺點：macOS 原生視覺質感、標題列整合與終端排版體驗較弱。

## Decision
1. 新增 Workspace Crate **`crates/wells-app`**（產出執行檔 `wells-app`，並提供 `scripts/bundle-macos-app.sh` 打包 `Wells.app`），依賴 **`gpui = "0.3.0"`** 與 **`gpui_platform = { version = "0.3.0", features = ["font-kit", "runtime_shaders"] }`**。
2. 沿用 `wells-core` 的 Unix Domain Socket JSON-RPC 2.0 協議（`session.list`、`events.subscribe`、`session.attach`、`session.input`、`session.resize`、`session.spawn`、`session.kill`、`session.remove`），將背景非同步通訊封裝在獨立可測試的 `AppBackend`（執行於專屬 Tokio runtime 並透過 channel 與 GPUI 主執行緒同步）。
3. 終端渲染由本地 `vt100::Parser` 接收 `session.attach` 快照與即時輸出流，轉換為帶 ANSI/TrueColor 樣式的行段供 GPUI 繪製；按鍵事件經純函式編碼器送往 `session.input`。
4. Workspace 版面（側邊欄、分割窗格、篩選狀態）以 JSON 儲存於 `~/.config/wells/layout.json`，供使用者與 Coding Agents 檢視及擴充。

## Consequences
- **Positive**: 零 Electron、零 Node.js、零 Xcode.app 依賴，提供 120 FPS 原生 macOS 桌面體驗，且所有狀態機、版面樹、終端樣式轉換與 daemon 同步皆可無頭自動化測試。
- **Trade-offs / Risks**: 首次引入 `gpui 0.3.0` 會增加冷編譯時間；滑鼠拖曳選字、超連結點擊與進階 CJK IME 細節將在後續迭代持續打磨。
- **Verification**:
  - Unit tests（毫秒級、無須視窗系統）：Layout tree / JSON 序列化、Attention Inbox 排序與篩選、`vt100` cell 樣式轉換、鍵盤轉 PTY 位元組編碼。
  - Integration tests（`wells-test-harness`）：`AppBackend` 連接真實 `DaemonServer`、事件同步、attach 雙向 I/O、斷線重連與零孤兒驗證。
  - Bundle 驗證：`scripts/bundle-macos-app.sh` 產出之 `Info.plist` 通過 macOS `plutil -lint`。
