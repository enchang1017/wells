# ADR-0058: 從 statusLine 取得 Claude 對話 ID，並以 transcript 補回舊成員

- **Status**: Accepted
- **Date**: 2026-12-24
- **Related Features**: `F81`（延伸 ADR-0053、F72 的 statusLine 注入、F75 的 Revive Team）

## Context

Revive Team 與單一 session 還原都透過 `AgentRegistry::build_resume_command` 產生
`claude --resume <id>`；沒有 `agent_session_hash` 時只能重跑原本的 `claude`，開出一個空白對話。
Claude 的對話 ID 過去只有兩個來源：

1. PTY 輸出掃描 `claude --resume <id>`：Claude 只在正常結束時印出，被 App 關閉、daemon 停止或當機
   帶走的 session 永遠拿不到 ID。
2. `wells hooks ingest`：需要使用者自行安裝全域 Claude hooks。

但 Wells 啟動的每個 Claude 都已經透過 `--settings` 注入 statusLine（F72），Claude 每次更新狀態列都會把
包含 `session_id`、`cwd`、`transcript_path` 的 JSON 從 stdin 傳給 `wells quota statusline`，而子進程環境
帶有 `WELLS_SESSION_ID` 與 `WELLS_SOCKET`。

## Options Considered

1. **要求使用者安裝 Claude hooks**：不需改程式，但大多數使用者不會裝，修不到問題。
2. **在 `--settings` 額外注入 SessionStart hook**：可行，但會與使用者自己的 hooks 合併，且 `/clear`、
   `/resume` 後仍需另一個事件。
3. **沿用 statusLine 作為 ID 通道（採用）**：已存在、每個 Wells 啟動的 Claude 都有、`/clear`、`/resume`
   換 ID 時下一次狀態列更新就帶出新 ID。
4. **只靠 transcript 推測**：能補救舊資料，但同資料夾多個 Claude 時無法確定，不能當主要來源。

## Decision

- `wells quota statusline` 從 stdin 解析 `session_id`，以 `is_valid_session_hash` 驗證；有
  `WELLS_SESSION_ID` 時以 `session.update_meta`（`agent_session_hash`）送到 `WELLS_SOCKET` 指向的 daemon，
  連線與呼叫各有 500 ms 上限。任何錯誤只寫到 stderr，狀態列輸出與 `--chain` 原本的 statusLine 一律照常執行。
- 去重：在 `--out` 所在目錄的 `claude-sessions/<WELLS_SESSION_ID>` 存放最後成功送出的 ID（原子寫入）。
  ID 相同就不送；ID 不同（`/clear`、`/resume`）就覆寫，最新的 ID 勝出。只有 RPC 成功才更新標記檔。
- `update_meta` 一律覆寫 hash，並經 `SessionMetaUpdated` 寫入磁碟上的 `SessionRecord`，還原路徑直接讀到。
- 舊成員補救（`wells_core::resume_recovery`）：Revive Team 規劃完成後，對沒有 hash 的 Claude 成員讀取
  `$CLAUDE_CONFIG_DIR/projects`（預設 `~/.claude/projects`）下以 cwd 編碼（非英數字元換成 `-`）的資料夾中的
  `*.jsonl`，只在**明確**時採用：
  - transcript 的 cwd 與成員相同（transcript 未記錄 cwd 時以資料夾名稱為準），且活動時間
    `[開始, 最後活動]` 與成員的存活期間 `[created_at, 結束]` 重疊（結束 = 結束時間、`lost` 紀錄時間或最後一筆
    audit 時間）。
  - 已被其他 Wells 紀錄的 hash 佔用的 transcript 不列入。
  - 剩下的候選若彼此時間重疊（同時有兩個對話）視為不明確；彼此不重疊（`/clear` 造成的接續）取最後一個。
  - 同資料夾、同 agent 種類、沒有 hash 且存活期間與選中 transcript 重疊的其他 Wells 紀錄存在時，視為不明確。
  - 不明確或找不到時照舊開新對話，並在 Revive 摘要中顯示「<name>: no saved conversation, started fresh」。
- 補救只在 App、CLI、TUI 共用的 `team_revive::recover_missing_hashes` 執行；單一 session 還原與 closed tabs
  直接受益於 statusLine 綁定，不另做 transcript 補救。
- `claude --resume <id>` 一律在原紀錄的 cwd（或 worktree）啟動：`build_revive_spawn_params` 沿用 `record.cwd`，
  Claude 依 cwd 找 transcript 資料夾。

## Consequences

- **Positive**：Wells 啟動的 Claude 不需任何使用者設定即可在被中斷後接續原對話；舊成員多數能從 transcript
  補回；無法確定時明確告知而不是悄悄開空白對話。
- **Trade-offs / Risks**：`WELLS_QUOTA_STATUSLINE=0` 或使用者在指令列自帶 `--settings` 時沒有 statusLine，
  仍退回原本的來源。每個 session 留下一個極小的標記檔。transcript 補救只讀取單一 project 資料夾，
  Claude 對超長路徑使用的雜湊資料夾名稱不在範圍內（找不到時開新對話並提示）。Codex 沒有對應的 statusLine
  通道，維持既有的 PTY 掃描。
- **Verification**：單元測試涵蓋 stdin 解析與驗證、去重標記、transcript 配對（重疊、佔用、同時對話、
  `/clear` 接續、競爭紀錄、cwd 不符）與摘要文字；整合測試在 `TestSandbox` 中以 `WELLS_SESSION_ID` 執行
  `wells quota statusline`，驗證磁碟上的 `SessionRecord` 帶有 hash，且 Revive Team 以記錄 argv 的假 `claude`
  實際收到 `--resume <id>` 並在原 cwd 啟動。
