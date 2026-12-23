# ADR-0054: 更新後自動重開 App 並完整還原狀態（F76）

- **Status**: Accepted（修訂 [ADR-0041](./ADR-0041-local-updates-and-rollback.md) 的「使用者自行結束並重開 App」）
- **Date**: 2026-12-23
- **Related Features**: `F76`（延伸 F50、F73）

## Context

ADR-0041 安裝新版後只顯示「Quit and reopen Wells」，使用者得自己關掉再打開，而且重開後只會回到 `layout.json` 有存的部分。使用者要求：更新完 App 要自己關掉、自己重開到新版本，並帶著原先狀態，一個都不能少。

限制：

- ADR-0041／ADR-0046：更新不能停止 daemon，也不能結束 session。
- AGENTS.md §5：Tokio 多執行緒進程不能 `fork()`；背景程序要用 `Command` 重新執行。
- 本機重建與沒有 Developer ID 的發行包都是 ad hoc 簽章；重開機制不能依賴簽章或 Sparkle 類框架。
- 正常結束再打開時，`layout.json` 已保存 Space、分頁（含 F73 釘選的工具分頁）、分割、焦點 pane 與 pane 綁定的 session；但視窗位置大小、目前畫面（Dashboard／Workflow／Git）、開著的彈出視窗與 Settings 頁、尚未送出的文字（Quick Reply、Needs You 回覆、New Session、Launcher）、未儲存的外觀設定、History 搜尋字、折疊的 Team、捲動位置都不會保存。

## Options Considered

1. **只靠 `layout.json`，結束後由使用者重開**：現況；會遺失上述狀態，也不符合需求。
2. **App 在結束前 `exec` 新的執行檔**：GPUI／AppKit 進程內 `exec` 會留下 Dock 與視窗伺服器狀態不一致；而且在 Tokio 進程內不能 fork。
3. **連同 daemon 一起重啟，以 PTY fd 交接零中斷升級 daemon**：可以讓 daemon 也換新版，但需要新的 IPC 與 fd passing 協議，範圍過大。
4. **寫還原清單 → 啟動一個獨立的等待程序 → App 結束 → 等待程序在舊 pid 消失後 `open` 新 bundle → 新 App 讀清單還原並逐項驗證（採用）**。

## Decision

- **何時重開**：安裝成功（`plan == "apply"` 且有安裝版本）後，不論是使用者按的 Apply 還是 automatic 模式的背景安裝，都進入重開流程。只有目前執行檔位於被更新的 `Wells.app` 內才會重開；從 `cargo run` 等非 bundle 執行時維持原本的「Quit and reopen」橫幅。
- **先問再重開**：`relaunch::decide_restart` 是純函式。有 session 處於 `blocked`（等使用者輸入或核准）或有尚未送出的文字（Quick Reply、Needs You 回覆、New Session、Launcher、未儲存的外觀設定）時，橫幅顯示原因與「Restart now」「Later」；否則直接重開。選 Later 後橫幅改為「Restart to finish the update」並保留「Restart now」。
- **還原清單**：`<state_dir>/relaunch/restore.json`（`RestoreManifest`，`format: 1`），以暫存檔加 rename 原子寫入，內容為：完整 `WorkspaceLayout`、pane→session 的 live 綁定、結束時仍在執行的 session（id 與名稱）、文字草稿、未儲存的外觀設定、Settings 是否開啟與頁籤、工具彈出視窗（含 Git 的 Team 脈絡）、Launcher、⌘K、Skill 指南、Agents 面板、Inspector timeline、目前畫面、折疊的 Team、往上捲的 pane 與距底部行數、視窗位置大小與狀態。無法還原的項目（Space／分頁改名對話框、Workflow 表單、Activity 畫面）在快照時就列入 `not_restorable`，重開後一定會列在缺漏清單，不會默默丟掉。
- **重開機制**：`Relauncher` trait。正式實作 `SystemRelauncher` 以 `Command::new("/bin/sh")` 加 `process_group(0)` 啟動一段固定腳本，pid 與 App 路徑以位置參數傳入（不拼字串）：每 0.1 秒以 `kill -0` 檢查舊 pid，消失後 `exec /usr/bin/open <Wells.app>`；60 秒內舊進程沒結束就放棄，避免開出第二個實例。寫清單或啟動等待程序失敗時不結束 App，刪除清單並在橫幅顯示錯誤。測試用假實作記錄呼叫，不會結束或開啟任何 App。
- **還原與驗證**：啟動時若有清單，先套用 layout 與各項 UI 狀態（`main.rs` 用清單的視窗位置開窗），再由既有的 pane 同步重新 attach 每個 session。等到所有原本 live 的 pane 都 attach 完、捲動位置也套用後（最長 20 秒），重新擷取一份快照與清單逐項比對（`relaunch::missing_items`）。全部相符則刪除清單；有缺漏則在頂部橫幅列出每一項（例如「Session api (no longer running)」「Pane 7 not reattached」），清單改名為 `restore.incomplete.json` 留存，避免下次啟動重複套用。
- **daemon 不重啟**：更新與重開都不送訊號給 daemon，session 全部繼續執行。新 App 連到仍是舊 build 的 daemon 時，沿用 ADR-0008 的握手與既有的 daemon 版本警告橫幅；新 App 必須能與舊 daemon 一起運作。daemon 本身的零中斷升級（以 fd passing 把 PTY 交給新 daemon）列為未來工作。

## Consequences

- **Positive**：更新後不需手動操作；正常的結束與重開也能藉由同一份清單補齊原本沒保存的狀態（僅限更新觸發的重開會寫清單）。缺漏一定會顯示，不會默默遺失。
- **Trade-offs / Risks**：重開期間約一秒沒有 App 視窗；daemon 仍是舊 build，直到使用者自行 `wells server stop`。捲動位置以「距底部行數」還原，重開期間若有新輸出，畫面會停在同一行數而不是同一段文字。⌘K 與工具彈出視窗只還原開啟狀態，不還原其中的搜尋字（History 搜尋字除外）。
- **Verification**：單元測試涵蓋清單序列化往返、缺漏比對（session 結束、pane 未 attach、草稿遺失、捲動未套用、不可還原項目）、重開決策、等待腳本的參數。整合測試以 `TestSandbox` 與真實 daemon，從一個 `AppState` 擷取清單，在全新的 `AppState` 還原並重新 attach，驗證比對結果為空、session 未被中斷；另一個測試在中間結束一個 session，確認缺漏清單列出它。等待程序以假的 opener 驗證「等舊 pid 結束才開啟」。真正的結束與 `open` 新 bundle 無法自動測試。
