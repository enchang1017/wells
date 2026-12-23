# F77 — 終端連結：⌘ 懸停與點擊開啟

- **Status**: `in_progress`
- **Dependencies**: F31（終端文字精度）、F35（終端位址）
- **ADR**: [ADR-0055](../docs/adr/ADR-0055-terminal-hyperlinks-and-cmd-hover.md)

## 目標

像 iTerm、Ghostty、VS Code 終端一樣：按住 ⌘ 把游標移到連結上，連結加上底線、游標變成手指；⌘ 點擊用預設瀏覽器開啟網址，檔案與 `file:line`、session 位址維持原本的行為。

## 範圍

- OSC 8 超連結：掃描、每列範圍、隨捲動進入 scrollback、內容被覆寫時失效；只開 `http`、`https`、`mailto`、`file`。
- 跨行連結：soft wrap（vt100 換行旗標）與填到距右緣 2 欄以內的 hard wrap（Claude Code 自己斷行，含縮排續行、跨三列以上）。
- 網址緊貼中文或框線字元時仍可偵測。
- ⌘ 懸停：滑鼠移動與修飾鍵變化都會更新，放開 ⌘ 或移出窗格即清除；所有片段畫上 accent 底線、游標變手指。
- ⌘ 點擊：`/usr/bin/open`，失敗訊息顯示在橫幅；點擊位置不在可見文字上時不開啟。

## Definition of Done
- [x] ADR-0055（Accepted）與 ADR 索引。
- [x] 單元測試：`terminal_links::tests`（OSC 8 掃描器與 1-byte 拆塊、覆蓋層進入 scrollback 與覆寫失效、soft/hard wrap 接續、CJK 欄位、框線、scheme 白名單、`file://` 解碼）。
- [x] GPUI 測試：`ui::gui_regression::terminal_links_tests`（⌘ 懸停標出跨行網址並在放開 ⌘ 時清除、⌘ 點擊開啟完整網址、OSC 8 開啟目標而非顯示文字、畫面外點擊不開啟、`open` 錯誤訊息、底線位置）。
- [x] pre-commit（fmt、clippy、unit、integration）通過。

## 已知限制
- 真正啟動瀏覽器與游標外觀無法自動測試（測試以 `opened_links` 記錄、以懸停狀態驗證）。
- Wells 沒有設定 `TERM_PROGRAM`／`FORCE_HYPERLINK`，agent 是否送出 OSC 8 取決於各工具自己的偵測。
