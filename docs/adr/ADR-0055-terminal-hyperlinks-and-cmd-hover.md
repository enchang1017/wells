# ADR-0055: 終端超連結（OSC 8）、跨行連結與 ⌘ 懸停

- **Status**: Accepted
- **Date**: 2026-12-23
- **Related Features**: `F77`

## Context
使用者回報在終端裡按住 ⌘ 移到連結上沒有任何「可點」狀態，⌘ 點下去也常常打不開瀏覽器。調查結果：

1. `wells-app` 的連結偵測一次只看一列（`terminal.rs` 的 `link_at_column`），長網址被終端自動換行（soft wrap）或被 Claude Code 這類 TUI 自己斷行（hard wrap）後，點任何一段都只拿到半截網址或什麼都沒有。
2. `vt100` 0.15.2 的 `osc_dispatch` 只處理 OSC 0/1/2，OSC 8 超連結直接丟掉；畫面上的字（例如 `PR #12`、檔名）不是網址時根本點不到。
3. 網址緊貼中文或框線字元（`連結：https://…`、`│https://…│`）時，整段被當成一個 token，不以 `https://` 開頭就不算連結。
4. 沒有任何懸停狀態；`open` 以裸名稱啟動、錯誤被 `let _ =` 吞掉。
5. 點擊位置在畫面外（被捲出去的列、標頭區）仍會被夾到第一/最後一列，可能誤開連結。

## Options Considered
1. **升級或 fork `vt100`**：0.16 起才有 callbacks，仍無每格超連結屬性；fork 會讓維護成本落在本專案。
2. **在餵給 `vt100` 之前自行掃描 OSC 8（採用）**：串流掃描器把 OSC 8 開/關事件切出來，以開/關當下的游標位置把格子範圍記在每列的覆蓋層上，捲動時跟著列進入 scrollback；畫面內容被覆寫時以「當時記下的文字」比對，不一致就視為失效。
3. **只靠純文字偵測**：無法處理顯示文字不是網址的情況。

## Decision
- 新模組 `wells_app::terminal_links`：`Osc8Scanner`（可跨 chunk、1-byte 拆塊、ST/BEL、4 KiB 上限後放行）、`HyperlinkOverlay`（每列 `LineLink`，隨捲動移入歷史、切換 alternate screen 時清空）、`link_hit_at`（先用 OSC 8，再用 soft-wrap 旗標或「填到距右緣 2 欄以內」的 hard wrap（Claude Code 自己斷行、續行縮排） 把多列接成一行偵測；跨 hard wrap 只接受網址）。
- `RenderedLine` 新增 `wrapped` 與 `links`。
- OSC 8 只接受 `http`、`https`、`mailto`、`file`（`file://` 解碼成本機路徑）；其他 scheme 不可點。
- UI：⌘ 按住且游標在連結上時，以 accent 色底線標出所有片段並把游標換成手指；放開 ⌘、移出窗格即清除。⌘ 點擊用 `/usr/bin/open` 開啟，失敗時把錯誤訊息顯示在橫幅。點擊位置不在可見文字範圍內時不開任何東西。

## Consequences
- **Positive**: Claude Code / Codex 等 TUI 的長網址、OSC 8 連結都能點，且有清楚的懸停回饋。
- **Trade-offs / Risks**: OSC 8 範圍以游標起訖位置推算，程式在連結中間移動游標時可能不準；以文字比對防止誤開。Hard wrap 為啟發式：該列填到距右緣 2 欄以內、網址延伸到該列結尾時才與下一列（去掉縮排）接續；若一般斷字剛好落在這個範圍且下一列開頭是普通字，可能誤接。Wells 目前沒有設定 `TERM_PROGRAM` / `FORCE_HYPERLINK`，所以 agent 是否真的送出 OSC 8 取決於各工具的偵測。
- **Verification**: 單元測試 `terminal_links::tests`（掃描器、覆蓋層、跨行、CJK、框線、scheme 白名單）；GPUI 測試 `ui::gui_regression::terminal_links_tests`（⌘ 懸停標出跨行網址、放開 ⌘ 清除、⌘ 點擊開啟完整網址與 OSC 8 目標、畫面外點擊不開啟、`open` 錯誤訊息）。
