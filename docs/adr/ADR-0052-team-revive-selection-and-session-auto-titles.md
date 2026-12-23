# ADR-0052: 團隊復原只帶回非手動結束的成員、死亡成員留在團隊視圖、Session 自動標題

- **Status**: Accepted
- **Date**: 2026-12-23
- **Related Features**: `F75`（修訂 ADR-0011 / F16、ADR-0012 / F20 的 Team Revive 行為）

## Context

使用者回報 History › Teams 的「Revive Team」按下去團隊沒有回來。追查發現：

1. `handle_revive_team`（app）與 `handle_team_revive`（CLI）對團隊 `member_session_ids` 裡的每一個歷史成員都嘗試重開，不分是否被使用者手動 kill/remove。成員清單會隨每次換人增長（例如 18 人）。
2. 每個成員的失敗（已刪除的 worktree 資料夾、名稱已被其他 session 使用、`--resume` 時把已解析的絕對路徑換回裸指令名）只送出一則 Banner，隨即被最後的摘要 Banner「N started」蓋掉，使用者看不到任何原因。
3. Dashboard／Flow 只從 daemon 的 session 清單建立成員；被移除或 daemon 重啟後的成員完全消失。
4. History 的 session 沒有名字時只顯示 8 碼 ID。

## Options Considered

1. **在 `SessionRecord` 新增「結束原因」欄位並改 daemon 事件**：最精確，但要改 IPC 事件格式。
2. **沿用既有資料判斷結束原因**（採用）：`RecoveryRecord`（`<state_dir>/recovery/<id>.json`）在 `session.kill`、`session.remove --force` 時會寫入 `manual_terminated`；`SessionRecord` 已有 `removed_at_ms`、`Lost` 稽核事件與結束訊號。不需新增協議欄位。
3. **自動標題由 app 讀 provider transcript 產生**：需要讀 `~/.claude`，必須尊重 F59 的使用者同意；只能當作補充來源。
4. **自動標題由 daemon 在輸入時擷取並寫入 `SessionRecord.auto_title`**（採用）：shell 與 agent 都適用（第一條送出的指令／prompt），不需要讀外部檔案。

## Decision

- **復原選擇**（`wells_core::team_revive::plan_team_revive`，app、CLI 共用）：依序判斷每位成員
  - daemon 中仍在執行 → `already running`。
  - 找不到持久化紀錄 → `no record`。
  - `RecoveryRecord.manual_terminated` 或 `SessionRecord.removed_at_ms` 已設定 → `manually stopped`，不復原。`RecoveryStore` 只在 `manual_terminated`、preserved 或已有檔案時才寫檔，所以一般 session 被 `session.kill`／`session.remove --force` 後一定留下這個檔案，daemon 關閉造成的結束則不會。結束訊號不能用來判斷：daemon 關閉同樣以 `SIGTERM`/`SIGKILL` 結束子行程。
  - 工作資料夾已不存在 → `folder missing`，不復原。
  - 其餘（daemon 中斷、`Lost`、崩潰、自行結束）→ 復原。Lead 先開，Worker 的 parent 改指向新的 Lead。
- **名稱衝突**：要用的名稱已被 daemon 中任何 session（含已結束）或同批次其他成員占用時，改用 `<name>-revived`、`<name>-revived-2`…。
- **指令**：原生 hash 復原時，若原指令第一個參數是含 `/` 的路徑且檔名就是 adapter 的 `cli_binary`，保留這個路徑；裸指令名仍用 adapter 設定（可被 `agents.json` 覆寫）（`AgentRegistry::build_resume_command_for`）。app 另外用登入 shell 的 PATH 解析執行檔（與啟動器相同）。
- **回報**：只送一則摘要 Banner，包含啟動數、已在執行數、因手動停止而略過數、資料夾不存在數、失敗數與第一個失敗原因。
- **團隊視圖**：Dashboard 與 Flow 對未封存的團隊，把 `member_session_ids` 中不在 daemon 清單裡的成員從 History 紀錄補上，顯示為 `Exited`／`Stopped`／`Lost` 並降低不透明度；點擊不做任何事。其他面板（側欄、Radar、Agents）不變。
- **自動標題**：
  - 新增持久化欄位 `SessionRecord.auto_title: Option<String>`（`serde(default)`，舊紀錄相容，schema version 不變）。
  - daemon 在 `write_raw_input` 與 `session.send`/`deliver`/`quick_reply` 寫入 PTY 時，用 `InputTitleCapture` 組出第一條送出的非空輸入行（處理退格、Ctrl-U、Ctrl-C、ESC 序列與 bracketed paste），經 `normalize_title` 正規化（單行、去除多餘空白、遮蔽密鑰、最多 40 字元、排除選單回覆如 `1`、`y`）後呼叫 `SessionStore::set_auto_title` 寫入一次。之後不再變更；有明確 `name` 的 session 不擷取。
  - 顯示順序（`record_title`）：明確 `name` → `auto_title` → `task_summary` → 已匯入的 provider 歷史標題（F59，只有使用者已同意匯入時才有）→ `<Agent> · <資料夾>`。History › Sessions 與 All 使用同一函式，搜尋也比對此標題。

## Consequences

- **Positive**：Revive Team 只帶回 daemon 重啟、崩潰等非自願中斷的成員；失敗原因看得到；團隊視圖保留死亡成員；History 有可讀標題。
- **Trade-offs / Risks**：
  - 自行結束（exit 0）的成員仍會被復原，因為沒有可靠訊號區分「做完」與「中斷」；使用者若不要，可先在 Wells 中移除。
  - 自動標題來自鍵盤輸入重建，對使用游標鍵編輯的輸入只能近似。標題只寫入一次，不會跟著對話改變。
  - provider 標題不寫回 `SessionRecord`，避免與 daemon 的寫入競爭；它由已匯入的索引決定，結果穩定。
- **Verification**：
  - Unit：`team_revive` 的結束原因分類、名稱避讓、摘要字串；`session_title` 的輸入重建、正規化與顯示順序；`adapters` 保留絕對路徑；`persist` 的 `set_auto_title`。
  - Integration：`crates/wells-app/tests/team_revive.rs`（daemon 重啟後復原、手動 kill 不復原、資料夾不存在與名稱衝突回報）、daemon 擷取第一條輸入並寫入 `auto_title`。
