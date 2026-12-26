# ADR-0060: 從 Codex 開啟中的 rollout 檔取得對話 ID，並以 rollout 檔補回舊成員

- **Status**: Accepted
- **Date**: 2026-12-25
- **Related Features**: `F83`（延伸 ADR-0058、F81）

## Context

Revive Team、單一 Revive、closed tab 重開與 `wells resume` 都透過 `AgentRegistry::build_resume_command` 產生
`codex resume <id>`。Codex 的 `agent_session_hash` 過去只有 PTY 掃描這個來源：Codex 只在正常結束時印出
`codex resume <id>`，全螢幕 TUI 的 `session id:` 橫幅幾乎不會以完整一行出現。被 App 關閉、daemon 停止或
當機帶走的 Codex 成員因此一律開出空白對話。

Codex 沒有 Claude statusLine 這種每次更新都帶 ID 的通道。可用的線索：

1. `notify` 設定：回合結束時以 JSON（含 `thread-id`）呼叫外部程式。
2. Codex 對每個對話寫入 `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-<本地時間>-<id>.jsonl`，第一行
   `session_meta` 帶 `id`、`cwd`、`timestamp`、`source`；寫入器在對話存續期間一直開著這個檔案
   （`codex resume` 以附加模式重新開啟同一個檔案，`/new` 開新檔案）。

## Options Considered

1. **以 `-c notify=[...]` 注入 Wells 的 notify**：每個 Wells 啟動的 Codex 都會有，但 `notify` 是單一陣列，
   會蓋掉使用者自己的 notify；要串接就得解析使用者的 `config.toml`、profile 與專案設定，且只在第一個回合
   結束後才拿得到 ID。
2. **監看 sessions 資料夾的新檔案**：仍需用 cwd 與時間推測屬於哪個 PTY，同資料夾多個 Codex 時無法確定。
3. **查詢 session 行程群組開著哪個 rollout 檔（採用）**：daemon 已用 libproc 列出行程群組
   （`process_group_agent`）；`proc_pidinfo(PROC_PIDLISTFDS)` + `proc_pidfdinfo(PROC_PIDFDVNODEPATHINFO)`
   直接指出是哪個行程開著哪個 rollout 檔，不需推測、不改使用者設定、不需修改 Codex 的 argv。
4. **只靠 revive 時掃描 rollout 檔**：能補救舊資料，但同資料夾多個 Codex 時無法確定，不能當主要來源。

## Decision

- **即時綁定**：daemon 每 `WELLS_CODEX_ID_SWEEP_MS`（預設 3000 ms，`0` 關閉）掃描一次執行中的 Codex session
  （`agent_kind` 或指令判定為 Codex）。以 session 的 pgid 列出群組內所有行程，讀取其 vnode fd 的路徑，
  只接受檔名為 `rollout-…-<36 字元 UUID>.jsonl` 的檔案。
  - 只有一個時直接採用；多個時讀取每個檔案的第一行，排除 `session_meta.source` 為 subagent 的對話，
    其餘取檔名時間最新者（`/new`、`/resume` 後最新的對話勝出）。
  - ID 與目前的 `agent_session_hash` 相同就不動作；不同就覆寫並發出 `SessionMetaUpdated`，經既有的
    EventSink 寫入磁碟上的 `SessionRecord`。
- **Revive 時補救**（`wells_core::resume_recovery`，與 ADR-0058 共用規則）：沒有 hash 的 Codex 紀錄掃描
  `$CODEX_HOME/sessions`（預設 `~/.codex/sessions`）中與存活期間重疊的日期資料夾：
  - 日期以 UTC 計算並前後各多一天（資料夾名稱用本地日期）；最多 62 天，超過時只取存活期間最後 62 天。
  - 只讀取 mtime 不早於存活開始（減 slack）的 `rollout-*.jsonl`，沿用 `provider_history` 的檔頭解析取得
    `id`、`cwd`、開始與最後活動時間。
  - 只接受 cwd 與紀錄相同（含 realpath 別名）的檔案，之後套用 ADR-0058 的配對：存活期間重疊、已被其他
    紀錄佔用的 ID 排除、候選彼此重疊視為不明確、彼此接續取最後一個、同資料夾同種類沒有 hash 的競爭紀錄
    視為不明確。
- **共用入口**：`RecoveryRoots`（Claude projects 與 Codex sessions 根目錄）取代原本單一的 projects 參數，
  `plan_team_revive_with_recovery` 與新的 `recover_record` 都用它。Revive Team（App、CLI、TUI）與單一
  session 還原（App 單一 Revive、TUI Revive、`wells resume`）都經過 `recover_record`；closed tab 重開沿用
  App 狀態中的 session 快照，不讀紀錄，直接受益於即時綁定。
- `codex resume <id>` 一律在原紀錄的 cwd（或 worktree）啟動；無法確定時照舊開新對話，Revive 摘要與 JSON 的
  `started_fresh` 規則不變。

## Consequences

- **Positive**：Wells 啟動的 Codex 不需使用者設定，在第一筆 rollout 寫入後數秒內就有 ID，被中斷後也能接續；
  舊成員多數能從 rollout 補回；無法確定時明確告知。
- **Trade-offs / Risks**：依賴 Codex 在對話期間保持 rollout 檔開啟與檔名格式；格式改變時退回 revive 時的
  補救與 PTY 掃描。Codex 在第一個輸入前可能尚未建立 rollout 檔，此時沒有可接續的對話。Codex 若不在
  session 的行程群組內（例如在 shell session 中手動執行）不會被掃描。從很久以前的 rollout 檔
  `codex resume` 而沒有 hash 的紀錄，因日期資料夾範圍不會被補救。
- **Verification**：單元測試涵蓋 rollout 檔名解析、多檔選擇（subagent 排除、最新者）、日期資料夾範圍與上限、
  `CODEX_HOME`、rollout 配對（重疊、佔用、同時對話、接續、競爭紀錄、cwd 不符、symlink cwd）與
  `recover_record`；libproc 結構大小與「本行程開著的檔案能被列出」；整合測試在 `TestSandbox`（匯出 sandbox
  內的 `CODEX_HOME`）中以開著 rollout 檔的假 `codex` 驗證 daemon 即時把 ID 寫入紀錄，以及 Revive Team 對
  沒有 hash 的成員從 rollout 檔補回並以 `codex resume <id>` 在原 cwd 啟動。
