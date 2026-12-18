# ADR-0031: 桌面控制端點、`wells desktop` 自動化與遮蔽截圖（F41）

- **Status**: Accepted
- **Date**: 2026-12-19
- **Related Features**: `F41`, `F33`, `F35`, `F40`

## Context
ADR-0019 建立了 `ActionRegistry`（動作 id、情境、參數說明、預設鍵位），但只有 App 內的 Command Palette 能執行它；Agent、腳本與使用者都無法從終端得知 App 目前選取哪個 Space／分頁／窗格，也無法重現 UI 錯誤或取得畫面。F41 要求：

- CLI 能列舉與執行 UI 動作、查詢選取狀態、定位視窗與錯誤。
- 截圖只能由使用者主動觸發，提供遮蔽選項；沒有開啟視窗時要明確報錯。

限制條件：

- GPUI 的 `Window`／`Context` 只能在主執行緒使用，不能讓 socket 執行緒直接讀寫 view。
- `DaemonEvent` 與 daemon 的 JSON-RPC 方法都綁定 session（ADR-0030 第 2 點）；把 UI 狀態放進 daemon 會讓 daemon 依賴 App 的版面語意。
- ADR-0030 允許同一台機器上同時跑兩個 App 程序。
- 正式版 GPUI 沒有 `test-support`，`Window::render_to_image` 不能用；ADR-0016 的 Metal 截圖只適用於測試 binary。
- 終端內容可能含密鑰或客戶資料，截圖檔不能在要求遮蔽時留下未遮蔽版本。

## Options Considered
1. **經由 daemon 轉送**：App 透過既有 daemon 連線註冊、CLI 呼叫 daemon 新方法。不需要新 socket，但 daemon 要轉送 UI 專屬請求，App 未連上 daemon（正是需要診斷的時候）就完全無法使用。
2. **App 自己的 Unix socket（每個程序一個）＋ NDJSON JSON-RPC**：與 daemon 解耦，daemon 斷線時仍可診斷；多個 App 程序各自一個端點，由 CLI 彙整。
3. **AppleScript／Accessibility API**：不需要自訂協定，但拿不到 Space／分頁／session 等語意狀態，也要額外的輔助使用權限。

## Decision
採用選項 2。

1. **端點位置與生命週期（`wells-core::desktop_control`）**：每個 App 程序在 daemon socket 同一目錄（預設 `/tmp/wells-<uid>/`，該目錄為 `0700`）綁定 `desktop-<pid>.sock`，權限 `0600`，並以 `getpeereid` 拒絕不同 uid 的連線。啟動時只清除 PID 已不存在的 `desktop-*.sock`；若目標路徑是一般檔案則拒絕覆寫。App 結束時（`on_app_quit` 與 `Drop`）刪除自己的 socket。CLI 掃描目錄，PID 已死或連不上的 socket 一律視為 stale 並略過，CLI 不刪除不屬於自己的檔案。
2. **協定（`wells-protocol::desktop`）**：沿用 JSON-RPC 2.0 NDJSON，方法獨立於 daemon 的 OpenRPC 清單：`desktop.ping`、`desktop.windows`、`desktop.state`、`desktop.actions`、`desktop.run_action {action_id, params}`、`desktop.capture {redact}`、`desktop.diagnostics`；除 ping 外都可帶 `window`。參數結構使用 `deny_unknown_fields`。新增錯誤碼：`-32020 NoWindow`、`-32021 WindowNotFound`、`-32022 UnknownAction`、`-32023 ActionUnavailable`、`-32024 InvalidActionParams`、`-32025 WindowUnresponsive`、`-32026 ActionFailed`。
3. **執行緒模型**：socket 執行緒只做解析與路由。`DesktopControlHub` 保存已註冊視窗的 `mpsc::Sender`；每個 `WellsAppView` 以 `cx.spawn_in(window, …)` 每 16 ms 取出請求，在 GPUI 主執行緒用 `&mut Window` 作答，再經回覆通道送回。等待回覆有 5 秒上限，逾時回 `WindowUnresponsive`，不會卡住 UI 或 socket 執行緒。未指定視窗時選目前的 key window，否則選第一個開啟的視窗；視窗關閉時 `WindowRegistration` 的 `Drop` 自動取消註冊。
4. **動作（`wells-app::desktop_actions`，純函式）**：動作清單直接來自 `ActionRegistry`，附目前有效鍵位與可用性。CLI 執行時依序檢查：動作是否存在 → 參數（未宣告的鍵、必填、空值、控制字元、長度 512、`1..9`、`path` 須為絕對路徑或 `~`）→ 可用性（設定、Space 對話框、改名對話框、啟動器開啟時，非 Global 動作不可用；終端編輯與清除需要已附著的 session；`tab.select_N` 不可超過分頁數）。`tab.select_N` 隱含 `index=N`，傳入不同值會被拒絕。帶參數時 `space.new name=…`、`tab.rename title=…`、`terminal.find query=…` 直接套用並送出，`session.new cwd=…` 只預填啟動器、不自動啟動 Agent；其餘動作走與 Command Palette 相同的 `dispatch_shortcut_action(_, from_palette = true)`。
5. **狀態與診斷**：`desktop.state` 回傳視窗、surface（terminal／dashboard／workflow／activity 與團隊）、Space、分頁、焦點窗格、縮放、焦點 session（id、名稱、短位址、狀態、是否附著）、側欄與 Inspector、開啟中的 overlay、daemon 連線。`desktop.diagnostics` 回傳目前問題（daemon 未連線、版本不符、keymap／偏好設定損毀、Space 對話框錯誤、媒體貼上錯誤、目前狀態列）與最近 50 筆狀態列訊息（依關鍵字分為 error／warning／info，附時間）。`wells desktop diagnose` 另外列出本機 daemon socket 與所有 desktop socket（live／stale），App 未執行時仍會輸出這部分。
6. **截圖與遮蔽**：只有使用者執行 `wells desktop screenshot <path.png> [--redact]` 才會截圖，App 不主動截圖也不寫檔。App 回傳視窗的原生 `windowNumber`（從 `raw-window-handle` 的 `NSView` 取得）、邏輯尺寸與遮蔽區域；CLI 以 `/usr/sbin/screencapture -x -o -l<windowNumber>` 擷取，因此螢幕錄製權限屬於使用者執行指令的終端機。遮蔽區域在每次 render 時以 canvas 記錄：主要內容區（終端窗格、Needs You、Quick Reply、Inspector、Dashboard／Workflow），以及開啟中的 History、Palette、Agents 面板與啟動器；側欄、分頁列與視窗外框保留。像素座標依「影像寬度 ÷ 邏輯寬度」縮放，起點向下取整、終點向上取整，確保完整覆蓋。擷取先寫到同目錄的暫存檔（`0600`），遮蔽完成才改名為目標檔；任何一步失敗都刪除暫存檔。要求遮蔽但沒有任何區域可遮、或區域不在影像內時拒絕儲存。`WELLS_SCREENCAPTURE` 可替換擷取程式，用於測試。
7. **CLI（`wells-cli::desktop`）**：`wells desktop windows|state|actions [--available]|run <action-id> [-p K=V]…|screenshot <path> [--redact]|diagnose`，全部支援 `--json`，除 `windows` 外都支援 `--window ID|PID:ID`。多個 App 程序時，未指定視窗會選有 key window 的程序；只給 `ID` 而多個程序都有時要求改用 `PID:ID`。結束碼：`3` 表示 Wells.app 未執行（訊息附 stale socket 數）、`4` 表示 App 已執行但沒有開啟的視窗、`1` 表示其他錯誤；`--json` 時錯誤也以 `{"error": {"message", "code"}}` 輸出到 stdout。

## Consequences
- **Positive**：Agent 與腳本可以用穩定的動作 id 操作 App、讀取選取狀態並自行判斷錯誤類型；daemon 斷線時仍能診斷；遮蔽截圖不會留下未遮蔽檔案。
- **Trade-offs / Risks**：
  - 遮蔽區域來自上一個 render 的畫面；在動作執行後立刻截圖，最多相差一個 frame（約 16 ms 輪詢＋一次 render）。
  - 遮蔽範圍是區塊而不是文字：主要內容區整塊塗黑，側欄中的團隊名稱與分頁標題不遮蔽。
  - `screencapture` 需要終端機有螢幕錄製權限，沒有權限時會明確失敗並提示到「系統設定 › 隱私權與安全性」開啟。
  - `wells desktop run` 與 Command Palette 一樣能執行 `pane.close`、`tab.close`，依 ADR-0028 會終止 session；CLI 不另外確認。
  - 每個 App 程序目前只有一個視窗；hub 已支援多個視窗註冊，日後新增 New Window 不需改協定。
- **Verification**：
  - Unit tests：`wells-protocol::desktop`（方法路由、未知欄位、空 action、參數往返）；`wells-core::desktop_control`（socket 路徑與 PID 解析、掃描與 stale 清除、視窗選擇、逾時與關閉、fan-out、`0600` 權限與 NDJSON 往返、殘留 socket 取代但不覆寫一般檔案、解析錯誤保留 request id）；`wells-app::desktop_actions`（未知動作、必填、未知參數、控制字元、長度、路徑、`1..9` 與隱含 index 衝突、overlay／session／分頁數可用性、描述清單）；`wells-app::desktop_diagnostics`（分類、去重、上限）；`wells-cli::desktop_capture`（座標縮放與夾限、目的地驗證、遮蔽像素、失敗不留檔）；`wells-cli::desktop`（`--window` 解析、`--param` 解析、多程序選擇與歧義、結束碼、clap）。
  - GPUI headless（`wells-app/src/ui/desktop_control_tests.rs`）：狀態與 overlay、動作派送與錯誤碼、參數套用、遮蔽區域只在要求時回傳、診斷、hub 請求在 UI 執行緒回答。
  - `TestSandbox` 跨程序（`wells-cli/tests/desktop_cli.rs`）：真實 `DesktopControlServer` 搭配測試視窗，以 `wells` binary 驗證未執行（含 stale socket）、無視窗、windows／state／actions、run 與錯誤對應、截圖與遮蔽（替換 `screencapture`）、權限失敗不留檔、diagnose。
