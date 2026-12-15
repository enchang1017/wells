# F31 — 終端搜尋與文字精度

- **Status**: `done`
- **Dependencies**: F28
- **ADR**: [ADR-0018](../docs/adr/ADR-0018-terminal-search-ime-and-text-precision.md)

## Definition of Done

- [x] 搜尋歷史、選取複製、連結跳轉與捲動定位
- [x] 回歸中英混排、框線、寬字、emoji、IME、替代畫面與縮放
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## 實作摘要

- **終端內搜尋（`crates/wells-app/src/terminal.rs`、`ui.rs`、`keymap.rs`、`ui/team_workspace.rs`）**：
  - 實作純邏輯 `SearchMatch`、`TerminalSearchState`、`find_terminal_matches`、`apply_search_highlights` 與 `compute_scroll_offset_for_line`，支援跨歷史 scrollback + 可見畫面的 ASCII/CJK/大小寫切換搜尋與高對比高亮。
  - 在聚焦窗格內提供浮動 `term-search-bar`（含 `term-search-input`、`term-search-prev`、`term-search-next`、`term-search-case`、`term-search-close`），以 `⌘⇧F` 或 Command Palette `Find in Terminal` 開啟（維持 F25 規則不綁定裸 `⌘F`），`Enter`/`Shift+Enter` 跳轉並捲動定位，`Esc` 關閉且零按鍵洩漏至 PTY。
- **中文／日文 IME 組字支援（`EntityInputHandler`）**：
  - 新增純邏輯 `ImeCompositionState` 並在 `WellsAppView` 實作 GPUI 0.3.0 `EntityInputHandler`（`window.handle_input` + `ElementInputHandler`），於組字期間在游標或搜尋框內顯示底線預覽（marked text），並阻擋未確認按鍵直通 PTY；確認送字時將完整 UTF-8 送入對應輸入框或聚焦 PTY。
- **中英框線表格對齊、Emoji、`Shift+Enter` 與 `⌘K` 清除**：
  - 新增 `char_display_width`、`is_box_drawing_char` 與 `segment_line_for_cell_grid`，對含寬字（CJK / 全形 / Emoji）與框線字元（`U+2500..=U+257F`）的行依精確 `col_span * cell_width_px` 定寬繪製，確保中英混排 Markdown/TUI 表格右框線對齊。
  - `encode_keystroke_with_shift` 支援 `Shift+Enter` 送出標準 CSI u（`\x1b[13;2u`），保留一般 `Enter` 送出 `\r`。
  - 新增 `TerminalGrid::clear_scrollback_and_screen()` 並綁定 `⌘K` 與 Command Palette `Clear Terminal`。
- **字體縮放（`⌘+`/`⌘-`/`⌘0`）、連結跳轉（`⌘+Click`）與可視捲動條**：
  - 於 `WorkspaceLayout` 新增向後相容持久化欄位 `terminal_font_size: Option<f32>`（夾限 `[10.0, 24.0]`，預設 `13.0px`），縮放時重算字格並對可見窗格發送真實 `BackendCommand::Resize`。
  - 實作 `detect_links_in_line`、`link_at_column` 與 `resolve_link_target`（支援 `http(s)://` URL 與 `path/to/file.rs:line[:col]`），於 `⌘+Click` 開啟目標（測試模式使用可攔截記錄器避免啟動外部程式）。
  - 實作 `compute_scrollbar_thumb` 並在一般畫面可捲動時於終端右側渲染 4px 可視捲動條。

## 驗收記錄

- `cargo test -p wells-app --lib`：108/108 通過（含搜尋、IME 狀態機、Shift+Enter、CJK/框線/Emoji 對齊、連結解析、字體縮放與捲動條單元測試，以及 `gui_regression_f31_terminal_search_ime_links_clear_and_font_zoom` 與 `gui_regression_f31_search_isolates_live_pty_and_ime_commits_to_pty`）。
- `cargo test -p wells-app --test app_daemon_sync f31_font_zoom_triggers_real_pty_resize_and_zero_leaks`：於 `TestSandbox` 實測字體縮放觸發真實 PTY `TIOCSWINSZ` resize（`stty size` 驗證）且零孤兒進程殘留。
- `./scripts/gui-visual.sh headless`：10/10 GUI 互動回歸測試全數通過。
- `RUSTFLAGS="-D warnings" cargo clippy -p wells-app --features gui-visual --all-targets -- -D warnings`：0 warnings。
- `./scripts/verify.sh`：全 workspace 格式檢查、clippy `-D warnings`、unit tests、integration tests 與 `/tmp/w-*` 殘留檢查 6/6 全數通過。
