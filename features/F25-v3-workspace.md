# F25 — V3 原生工作區視覺一致性

- **Status**: `done`
- **Dependencies**: F22
- **ADR**: ADR-0015

## Definition of Done

- [x] 比對 V3 側欄、分頁、Dashboard、Workflow 及操作入口
- [x] 涵蓋 Standalone、空狀態、長名稱與窄視窗，不偽造資料
- [x] 驗證互動和視覺差異並保留驗收記錄

## 導覽與窗格資訊

- ⌘P「前往」回答「去哪裡」。預設只列待回覆與最近使用的工作，同一目的地只出現一次。用 Team、資料夾、分頁或 Agent 名稱過濾，主標題使用易讀名稱，副標題才放路徑或團隊。沒有歷史就顯示可切換的執行中工作。不要預先平鋪各隊的 Dashboard、Workflow 或歷史紀錄。
- 輸入 Dashboard、Workflow 或 History 時才顯示對應入口。鍵入 > 或按 ⌘⇧P 切到「指令」找動作，顯示動詞和快捷鍵。依本機 Herdr 設定不綁定 ⌘F。鍵位編輯屬 F33。
- ↑↓ 移動，Enter 前往或執行，Esc 關閉。選取及取消不把按鍵傳入 PTY。沒有符合項目時提供簡短提示，不以空白 Enter 執行有副作用的操作。
- 單窗格一般狀態僅保留分頁標題。分割時顯示可讀名稱與必要狀態，維持回到底部、異常與關閉操作。Session ID、啟動命令和連線細節在 Inspector 查閱。

參考 [VS Code 預設鍵位](https://code.visualstudio.com/docs/reference/default-keybindings) 與 [Herdr 指令](https://github.com/herdrdev/herdr-app/blob/master/docs/commands.md)。本機 Herdr 使用自訂 picker-plus，不假設所有使用者安裝該套件。

已於 2026-12-14 在原生 macOS AppKit + Metal 環境執行 `./scripts/gui-visual.sh e2e`（7 步驟涵蓋 Live Workspace、分割/分頁、⌘P Go to、⌘, Settings、Inspector/Agents、History 抽屜與 720×520 窄視窗），並逐張檢視產出截圖確認版面與文字截斷無誤；標題列雙擊與無頭互動回歸已納入 `F62` / CI。

## 標題列雙擊回歸驗收

- 展開及隱藏側欄，分別在一般與窄視窗雙擊分頁列空白處，應依 macOS 標題列偏好執行一次動作。使用預設縮放時，再次雙擊應還原視窗。
- 單擊空白處不縮放。操作分頁、關閉符號、新增、分割、Inspector 與 Go to 時，視窗大小應維持不變。
- GPUI 無頭測試驗證事件分派。實際視窗大小及還原位置須在 macOS 視窗環境驗收。
