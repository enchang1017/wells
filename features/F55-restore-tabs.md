# F55 — 復原已關閉分頁與已停放工作

- **Status**: `done`
- **Dependencies**: F28, F39, F54

## Definition of Done

- [x] ⌘⌥T 依關閉順序恢復分割、焦點和存活工作，不重開第二份程序
- [x] 已離線或結束的工作提示可用的恢復選項，測試最後分頁及多視窗
- [x] 補齊單元與 TestSandbox 整合測試，記錄對照原工作流的驗收結果。

## 與現行行為的對照

F29 的 Background & Parked 已移除（ADR-0028），`⌘W`／`⌘⇧W` 關閉即終止 session。F55 不恢復 detach，而是在關閉時記住分頁內容，`⌘⌥T` 再依 session 的狀態把工作帶回來。「已停放工作」在這裡指已關閉而被終止的工作。

## 驗收（2026-12-20）

決策記錄於 [ADR-0042](../docs/adr/ADR-0042-reopen-closed-tabs.md)（延伸 ADR-0028、ADR-0023、ADR-0030）。

- **記錄**：`⌘⇧W`、分頁 `×`、`tab.close` 會記下整個分頁；在分割中按 `⌘W` 或點窗格 `×` 會記下單一窗格。記錄內容為分割樹、焦點、縮放窗格，以及每個 session 的名稱、agent 種類、指令、cwd／worktree、team、角色、parent 與 resume id。最後一個分頁和最後一個窗格也會記錄，而且在視窗關閉之前就寫入磁碟。
- **儲存**：`<state_dir>/closed_tabs.json` 以原子寫入，最多保留 20 筆；檔案損毀時改名為 `.corrupt`。每次存取都會重新讀檔，多個視窗共用同一份清單，同一筆只會被取出一次。
- **復原**：`⌘⌥T`（`tab.reopen_closed`，預設 `cmd+alt+t`；比對既有預設鍵位後確認沒有衝突，與 Herdr 設定相同）依關閉的相反順序取出項目。Command palette 輸入 `reopen` 或 `closed`，會列出各筆已關閉分頁供挑選。仍在執行的工作直接重新掛載；已結束且有 resume id 的 agent，以 adapter 的 resume 參數（例如 `claude --resume <id>`）在原資料夾、原團隊、原角色重啟，團隊同時解除封存。daemon 啟動前會再檢查一次：如果已經有相同 id 或相同 resume id 的執行中 session，只掛載該 session。
- **無法恢復時**：shell、沒有 resume id、CLI 不在 login PATH 上、資料夾已刪除、daemon 或遠端機器離線，以及遠端已結束的 session，都會顯示佔位卡並說明原因。佔位卡提供 Start fresh here、Open history (⌘Y)（僅本機）與 Dismiss。
- **文件**：`crates/wells-cli/assets/SKILL.md` 第 6 節、`docs/herdr-migration.md`（新增 `tab.reopen_closed` 列，標為 partial）、`README.md` 的鍵位表。

### 測試

- **Unit**（`cargo test -p wells-app --lib closed_tabs::`）：13 passed。涵蓋相反順序與 20 筆上限、重新載入後 id 不重複、擷取分割／焦點／團隊身分、空分頁不記錄、存活 session 重新掛載、以相同 resume id 找到已存在的副本、假 `claude` 的 resume 參數（cwd、team、role、parent、PATH）、shell／無 resume id／缺 CLI／資料夾不存在、daemon 與遠端離線、PATH 解析拒絕相對路徑、Start fresh 不帶 resume 參數、分割重建，以及原子寫入、`.corrupt` 改名與不支援的版本。
- **GPUI**（`cargo test -p wells-app --lib ui::closed_tabs_tests`）：5 passed。
  - `cmd_alt_t_restores_splits_focus_and_live_work_in_reverse_close_order`：實際送出 `⌘⌥T` 按鍵。分割方向、焦點窗格與 session 都恢復，沒有送出任何 resume；第二次復原取回較早關閉的分頁，第三次顯示「No closed tabs」，磁碟上的清單已清空。
  - `ended_agents_resume_with_the_fake_cli_and_shells_offer_recovery`：resume 指令是 sandbox 內的假 `claude --resume conv-42`，帶原 cwd、team 與 Lead 角色，並清除封存請求。shell 窗格顯示佔位卡，三個按鈕都有繪製；resume 失敗時改顯示佔位卡；Open history 以名稱預先搜尋；Dismiss 移除窗格；Start fresh 重新啟動。
  - `cmd_w_on_the_last_pane_keeps_the_window_and_reopen_fills_it`：最後一個窗格。
  - `closing_the_last_tab_survives_a_restart_and_two_windows_restore_it_once`：最後一個分頁關閉並關掉視窗後，新開的視窗（等同重啟）可以復原；先前開著、清單過期的另一個視窗，再復原同一筆時會被拒絕。
  - `palette_lists_closed_tabs_and_reopens_the_picked_one`
- **Integration**（`crates/wells-app/tests/restore_closed_tabs.rs`，`TestSandbox` + 真實 daemon，PATH 只有假 CLI 目錄加 `/usr/bin:/bin`，送出前先檢查指令是假 CLI）：2 passed。
  1. `closed_agent_resumes_once_with_the_fake_cli_and_rejoins_its_archived_team`：kill 尚未完成時，判定為重新掛載。結束後封存團隊，再以 `ResumeIntoPane` 重啟：假 CLI 輸出 `FAKE-CLAUDE --resume conv-f55`，名稱、cwd、team、Lead 角色與 resume id 都相同；團隊解除封存，Lead 指向新 session。第二次送出同一個復原只得到 `PaneMatchedRunning`，執行中的副本仍只有 1 份。
  2. `missing_cli_relative_commands_and_deleted_folders_never_spawn`：CLI 不在 PATH 上時判定為 MissingCli；相對路徑指令與已刪除的資料夾都被 daemon 端拒絕，session 數量不變。
- **`./scripts/verify.sh`**：6 個關卡全數通過。fmt、clippy（`-D warnings`）0 警告；unit／bin 877 passed（其中 `wells-app` lib 411）；integration 217 passed；沒有殘留的 `/tmp/w-*`。

### 已知限制

- 已結束的 shell 無法恢復內容，只能在原資料夾重新開始。
- 遠端機器上已結束的 session 不會自動 resume，只提供 Start fresh（遠端仍在執行時會重新掛載）。
- 同時復原 Lead 與 Worker 時，Worker 的 `parent_session_id` 仍指向舊的 Lead id。
- 清單不保存終端畫面內容；重新掛載時顯示 daemon 目前的畫面。
