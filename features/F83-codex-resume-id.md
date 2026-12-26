# F83 — Revive 接續原本的 Codex 對話

- **Status**: `done`
- **Dependencies**: F81（Claude 對話 ID 與 transcript 補救）
- **ADR**: [ADR-0060](../docs/adr/ADR-0060-codex-session-id-from-open-rollout.md)

## 目標

Revive Team、單一 Revive 與 `wells resume` 帶回的 Codex 成員以 `codex resume <id>` 接續原本的對話，而不是開出空白對話。

## 範圍

- daemon 定期查詢 Codex session 行程群組開著的 rollout 檔，以最新的對話 ID 更新 `agent_session_hash`。
- `wells_core::resume_recovery`：沒有 hash 的 Codex 紀錄從 `$CODEX_HOME/sessions` 的 rollout 檔明確配對補回。
- `RecoveryRoots` + `recover_record` 由 Revive Team（App、CLI、TUI）與單一 session 還原（App、TUI、`wells resume`）共用。
- `TestSandbox` 匯出 sandbox 內的 `CODEX_HOME`。

## Definition of Done

- [x] 單元測試：rollout 檔名解析、開啟中檔案的選擇、日期資料夾範圍、`CODEX_HOME`、rollout 配對與 `recover_record`、libproc 結構。
- [x] 整合測試：假 `codex` 開著 rollout 檔時 daemon 把 ID 寫入磁碟紀錄；Revive Team 對沒有 hash 的成員從 rollout 檔補回，假 `codex` 在原 cwd 收到 `resume <id>`。
- [x] pre-commit（fmt、clippy、unit、integration）通過。

## 已知限制

- closed tab 重開讀 App 內的 session 快照，只受益於即時綁定，沒有 rollout 補救。
- 不在 session 行程群組內的 Codex（例如 shell session 中手動執行）不會被即時綁定。
