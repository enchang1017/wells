# ADR-0042: 復原已關閉分頁：存活工作重新掛載、結束的 agent 以供應商 resume id 重啟、絕不啟動第二份（F55）

- **Status**: Accepted
- **Date**: 2026-12-20
- **Related Features**: `F55`（延伸 ADR-0028、ADR-0023、ADR-0030）

## Context

ADR-0028 規定 `⌘W`／`⌘⇧W` 關閉即終止 session，並撤除了 Background & Parked（F29）。誤按 `⌘W` 時，工作就結束了，只能到 History（`⌘Y`）一筆一筆恢復，分割與焦點也不會回來。Herdr 的 macOS 設定把 `⌘⌥T` 綁成「復原已關閉分頁」，F55 要提供同等的流程，條件如下：

- 不能違反 ADR-0028：關閉仍然終止 session，Wells 不保留背景工作。
- 不能啟動第二份同一個程序。關閉的 kill 可能還沒完成，也可能有另一個視窗或 App 程序（ADR-0030 共享版面）已經復原了同一個分頁。
- 遠端機器可能離線，資料夾可能被刪除，CLI 也可能不在 login PATH 上。這些情況都要給使用者明確的選項，不能靜默失敗。
- 團隊的最後一位成員關閉時，App 會封存該團隊（ADR-0029 修正）。復原後成員要回到同一個團隊，並解除封存。

## Options Considered

1. **關閉改回 detach，復原只是重新掛載**：最簡單，但違反 ADR-0028，孤兒 session 會再度累積。
2. **復原時重跑原本的指令**：shell 可行，但 agent 會開出新的空白對話，原本的脈絡就沒了。
3. **記錄 session 身分，復原時依存活狀態決定重新掛載或以供應商 resume id 重啟（採用）**：存活的工作直接掛回；已結束且有 resume id 的 agent 用 adapter 的 resume 參數重啟；其他情況顯示佔位卡，讓使用者自行選擇。

## Decision

- **記錄**：關閉分頁（`⌘⇧W`、分頁 `×`、`tab.close`）或關閉窗格（`⌘W`、窗格 `×`）時，在終止 session 之前，先擷取分割樹、焦點、縮放窗格與每個窗格的 session 身分。身分包含名稱、agent 種類、指令、cwd／worktree、team id／name、角色、parent、供應商 resume id（`agent_session_hash`）、工作摘要與標籤。分割中的單一窗格記成單窗格項目；沒有任何 session 的分頁不記錄。最後一個分頁與最後一個窗格也會記錄，而且在視窗關閉之前就寫入磁碟。
- **儲存**：`<state_dir>/closed_tabs.json`（`version: 1`）最多保留 20 筆，最舊的先丟棄。檔案以原子寫入（同目錄暫存檔再 rename），上限 1 MiB。內容損毀或版本不支援時，改名為 `closed_tabs.json.corrupt` 並顯示提示，做法與 F49 的 `inbox.json` 相同。每次寫入與取出前都會重新讀檔，因此多個視窗或 App 程序共用同一份清單，同一筆項目只會被取出一次。
- **復原順序**：`⌘⌥T`（`tab.reopen_closed`）取出最近關閉的一筆，依關閉的相反順序復原。Command palette 輸入 `reopen` 或 `closed` 會列出各筆已關閉分頁，可以挑選其中一筆。復原時以新的 pane id 重建分割比例與方向，焦點與縮放窗格也會還原。項目優先放回原本的 Space；原 Space 不在時，改放同一台機器的 Space，再沒有就新建一個。如果該 Space 只剩一個未釘選的空白分頁，就直接取代那個分頁，最後一頁關閉後復原時不會多出空白分頁。
- **每個窗格的決策**（`closed_tabs::plan_session`，純邏輯）：
  1. daemon 或遠端連線離線時，顯示佔位卡，不做任何事。
  2. 同一個 session id 仍在執行，或另一個執行中的 session 有相同的 resume id 與 agent 種類時，重新掛載那個 session，不啟動新程序。
  3. 遠端已結束的 session 不重啟，顯示佔位卡。
  4. 本機已結束的 agent 如果有 resume id，而且 adapter 支援 resume，就用 `AgentRegistry::build_resume_command_for` 組出 resume 指令（例如 `claude --resume <id>`）。指令的執行檔在 login PATH 上解析為絕對路徑，在原本的 cwd／worktree 以原本的名稱、團隊、角色與 parent 啟動。
  5. shell、沒有 resume id、CLI 不在 PATH 上、資料夾已刪除：顯示佔位卡並說明原因，提供 **Start fresh here**（在原資料夾以 agent 的 CLI 或原 shell 重新開始，不帶 resume）、**Open history (⌘Y)**（本機才有，以 session 名稱預先搜尋）與 **Dismiss**（分頁內還有其他窗格時移除該窗格）。
- **daemon 端再次檢查**（`BackendCommand::ResumeIntoPane`）：啟動前再列一次 session。只要有相同 id 或相同 resume id 的執行中 session，就回傳 `PaneMatchedRunning`，由 App 掛載該 session，不呼叫 `session.spawn`。指令必須是可執行的絕對路徑，cwd 必須存在，否則回報失敗，窗格改顯示佔位卡。被取代的已結束 session 會先 `session.remove`，讓出原本的名稱；名稱被其他執行中的 session 佔用時，改用 `<name>-restored`。這個指令在斷線時不重送（`FailSpawn`）。
- **團隊**：重啟成功後以 `TeamStore::replace_member(old, new, preserve_lead)` 取代成員，這個呼叫會清除 `archived_at_ms`，團隊因此解除封存。App 也會清掉該團隊的封存請求記錄，之後再次全部關閉時仍會重新封存。團隊紀錄已不存在時，改以獨立 session 啟動並顯示提示。
- **快捷鍵**：`⌘⌥T`（`cmd+alt+t`），和 Herdr 的設定相同，也不與既有預設鍵位衝突。

## Consequences

- **Positive**：誤按 `⌘W` 可以在一個按鍵內拿回分割、焦點與 agent 對話。存活的工作不會被重開；兩個視窗同時復原時，清單會先擋掉第二次取出，daemon 端還會再檢查一次。
- **Trade-offs / Risks**：已經關閉的 shell 不能恢復內容，只能從同一個資料夾重新開始。遠端 session 結束後不會自動重啟，只提供 Start fresh。同時復原 Lead 與 Worker 時，Worker 的 `parent_session_id` 仍指向舊的 Lead id。清單存的是 session 身分與 resume id，不含終端畫面內容。
- **Verification**：`closed_tabs::tests`（13 個單元測試）涵蓋堆疊上限與順序、擷取、各種決策分支、PATH 解析、Start fresh 指令、分割重建，以及原子寫入與 `.corrupt` 改名。`ui::closed_tabs_tests`（5 個 GPUI 測試）涵蓋 `⌘⌥T` 依相反順序復原分割與焦點且不重開存活工作、以假 `claude` 組出 resume 指令、shell 佔位卡的三個選項、最後一個窗格、最後一個分頁在重啟後復原、兩個視窗只復原一次，以及 palette 挑選。`tests/restore_closed_tabs.rs`（2 個 TestSandbox 整合測試）以真實 daemon 與限制過的 PATH（假 CLI 目錄加 `/usr/bin:/bin`）驗證：假 CLI 以 `--resume` 在原資料夾、原團隊、原角色重啟並解除團隊封存；第二次復原只會掛載同一份；缺 CLI、相對路徑指令與已刪除的資料夾都不會啟動任何程序。
