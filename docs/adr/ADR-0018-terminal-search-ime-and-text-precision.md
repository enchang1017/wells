# ADR-0018: 終端搜尋、中文 IME 組字、全形字格精度與媒體貼上（F31、F32）

- **Status**: Accepted
- **Date**: 2026-12-14
- **Related Features**: `F31`, `F32`

## Context
目前 `wells-app` 的終端繪製與輸入（`crates/wells-app/src/terminal.rs`、`ui.rs`）已支援基礎 VT100、scrollback、TUI 滾輪與滑鼠選字，但在日常 macOS 開發上仍有五項核心缺口：
1. 沒有終端內搜尋（搜尋歷史與可見輸出、高亮匹配、上下跳轉）。
2. 尚未實作 GPUI `EntityInputHandler`，導致中文（注音／倉頡／拼音）與日文 IME 無法正常組字選字。
3. 中英混排與框線表格（如 Claude Code 輸出）因以 Flexbox 連續 run 排列，全形字寬與等寬 cell 未精準對齊，造成表格右框線歪斜。
4. 缺少 `Shift+Enter`（CSI u / modifyOtherKeys）換行編碼、字體縮放（`⌘+`/`⌘-`/`⌘0`）、URL / `file:line` 點擊跳轉、可視捲動條。
5. 尚未支援將本機檔案或剪貼簿圖片直接拖放／貼上到終端（自動轉義路徑或暫存圖片路徑供 coding agent 讀取）。

## Decision
1. **終端內搜尋（`crates/wells-app/src/terminal.rs`）**：
   - 新增純邏輯 `TerminalSearchState`（查詢字串、大小寫設定、匹配清單 `Vec<SearchMatch { line, start_col, end_col }>`、目前命中索引、下一個／上一個跳轉）。
   - 支援在整個 `rendered_lines()`（含歷史 scrollback 與可見畫面）即時檢索，高亮所有匹配項並以強調色標記目前命中項，同步將 `ScrollHandle` 捲動定位到該行。
   - 不與本機 Herdr 鍵位衝突（依 F25/F33 規則提供可重綁動作與明確快速鍵入口）。
2. **IME 組字支援（`EntityInputHandler`）**：
   - 在 `WellsAppView` 實作 GPUI `EntityInputHandler`（`selected_text_range`, `marked_text_range`, `replace_text_in_range`, `replace_and_mark_text_in_range`, `bounds_for_range`），於輸入法組字期間在游標處顯示預覽底線（marked text），確認送字時才將完整 UTF-8 送往 PTY stdin（或目前聚焦的文字輸入框）。
3. **文字精度、框線對齊與縮放**：
   - 針對含寬字（CJK / 全形 / Emoji）與框線字元（Box Drawing `U+2500..=U+257F`）的行，於純邏輯層依 cell column 寬度（1-cell / 2-cell）精準對齊輸出或定位寬度，避免中英混排表格右框歪斜。
   - 支援 `Shift+Enter` 送出標準 CSI u（`\x1b[13;2u`）或相容序列、動態字體縮放（`⌘+` / `⌘-` / `⌘0`，同步重算 `cols`/`rows` 並觸發 `PTY resize`）、URL 與 `file:line` 連結偵測與 `⌘+Click` 開啟、以及終端右側可視捲動條與 `⌘K` 清除畫面／scrollback。
4. **圖片與檔案貼上（F32）**：
   - 支援拖放檔案（`ExternalPaths`）進終端自動 POSIX shell-escape 路徑並貼入 PTY（支援 Bracketed Paste）。
   - 支援剪貼簿圖片貼上（`⌘V` 偵測到剪貼簿圖片時，安全寫入私有暫存目錄下的 PNG 檔案並將路徑貼入 PTY，供 Claude Code / Codex 直接讀取圖片）。

## Consequences
- **Positive**: 一次補齊 macOS 台灣／華語開發者日常使用 `Wells.app` 取代 Ghostty / iTerm2 最關鍵的終端基本功。
- **Verification**:
  - Unit tests：搜尋匹配／大小寫／捲動定位、中英寬字與框線對齊計算、URL/`file:line` 解析、字體縮放夾限、shell-escape 檔案路徑、IME marked-text 狀態機。
  - Integration / GPUI tests：搜尋面板輸入隔離、縮放觸發真實 `TestSandbox` PTY resize、拖放路徑與圖片貼上端到端驗證。
