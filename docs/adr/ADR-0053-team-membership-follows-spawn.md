# ADR-0053: 在團隊裡開的 session 自動成為團隊成員，Revive Team 帶回它們

- **Status**: Accepted
- **Date**: 2026-12-23
- **Related Features**: `F75`（補充 ADR-0052）

## Context

F75 第一版合併後，使用者在自己的機器上看到：Revive Team 會開出 session，但 (a) 開回來的不在團隊下，顯示為 Standalone；(b) 帶回的是早就死掉／被 kill 的成員，團隊倒下時還活著的成員反而沒有回來。

整合測試 `revive_team_brings_back_children_started_inside_the_team_as_members` 在修正前重現 (b)：lead 由團隊啟動，lead 用 Wells Skill 建議的 `wells run --bg`（只帶 `parent_session_id`）與 `wells run --team <id>` 各開一個 worker；daemon 重啟後 Revive Team 只開回 lead（`Revived team Crew: 1 started, 1 skipped (manually stopped)`）。

根因：`TeamRecord.member_session_ids` 只在少數路徑（app 啟動器、`wells team spawn`、workflow、adopt）被寫入。

- `session.spawn` 帶 `team_id`（`wells run --team`）時，session 的 `meta.team_id` 有值，Dashboard 會把它放在團隊下，但團隊紀錄沒有它，所以 Revive Team 看不到。
- `session.spawn` 只帶 parent（`wells run --bg` 由 lead 執行，`WELLS_SESSION_ID` 成為 parent）時，session 連 `meta.team_id` 都沒有：側欄以 parent 顯示在 lead 下，但 Dashboard 歸為 Standalone，團隊紀錄也沒有它。單獨 Revive 這種 session 時一樣是 Standalone，對應 (a)。
- 團隊紀錄只留下早期透過啟動器加入、後來被關掉的成員，所以舊版 Revive Team 只帶回它們，對應 (b)。

## Options Considered

1. **只在 CLI `wells run` 讀 `WELLS_TEAM_ID` 並呼叫 `add_member`**：只修一個客戶端，其他客戶端（app、TUI、第三方 RPC）仍會漏。
2. **daemon 在 `session.spawn` 統一處理**（採用）：沒有指定團隊但 parent 屬於某團隊時繼承 parent 的 `team_id`、`team_name`，角色預設 `worker`；成功後凡是帶 `team_id` 的 session 都寫入持久化團隊（`TeamStore::add_member`，已存在就不寫）。
3. **Revive Team 改為只看 `SessionRecord.meta.team_id`，放棄團隊成員清單**：既有紀錄的 parent-only 子工作仍然找不到，而且會失去 lead 的順序資訊。

## Decision

- `SessionManager::inherit_parent_team`：`team_id` 缺省且 parent 可解析為帶團隊的 session → 套用 parent 的團隊與 `worker` 角色。想開獨立 session 的子工作可用 `wells run --no-parent`。
- `DaemonState::register_team_member`：spawn 成功且 `meta.team_id` 對應到持久化團隊時呼叫 `add_member(..., set_as_lead = false)`。之後呼叫端的 `add_member`／`replace_member` 是冪等的（`replace_member` 會去重）。
- 既有資料：`plan_team_revive` 在已登記成員之後，另外找出「未登記但屬於團隊」的紀錄（`meta.team_id` 等於該團隊，或沒有團隊但 parent 鏈接到團隊成員），只有在它們非手動結束（`Lost`、紀錄未結束、或以訊號結束且沒有 `manual_terminated`）且結束時間在團隊最後一筆結束時間的 `TEAM_DOWN_WINDOW_MS`（120 秒）內時才復原，以 `worker` 身分加入團隊，parent 改指向新的對應 session。正常結束（exit code）或更早結束的不帶回。
- **只復原 agent 與互動 shell**（`team_revive::is_revivable_kind`）：agent kind 不是 `shell` 的 session（claude、codex、agy 等，可用 hash 續接或重新啟動）一律可復原；`shell` 只有在指令是單純的 shell（`sh`/`bash`/`zsh`/`fish`/`dash`/`ksh`/`tcsh`/`csh`/`nu`，參數只限 `-l`、`-i`、`-il`、`-li`、`--login`、`--interactive`）時才復原，等同在同一資料夾開新的 shell。其他指令（`cargo build`、部署腳本、`sh -c …`）在 daemon 重啟後自動重跑並不安全，一律不復原，摘要顯示「N skipped (command, not an agent)」。這條規則同時套用在已登記成員與未登記的團隊 session；它們仍會留在團隊 Dashboard／Flow 中。
- `AppState::team_member_sessions` 是 Dashboard、Flow、側欄分組的共同來源（`team_model::teams` 使用它），整合測試直接用它驗證復原後的成員。

## Consequences

- **Positive**：在團隊裡開的 agent 與指令都出現在團隊 Dashboard 下，並會在團隊倒下後被 Revive Team 帶回。
- **Trade-offs / Risks**：lead 用 `wells run --bg` 開的一般指令（例如 `cargo build`）也會成為團隊成員並顯示在團隊下，但 Revive Team 不會重跑它；要重跑需使用者自己再執行。以 agent kind 判斷 agent，若有人把一般指令標成 agent kind，它會被當成 agent 重新啟動。daemon 與客戶端都會寫團隊檔，沿用既有 read-modify-write，沒有跨程序鎖。
- **Verification**：
  - Unit：`team_revive::tests::unregistered_sessions_include_tagged_and_descendants_but_not_other_teams`、`plan_revives_unregistered_children_that_went_down_with_the_team_only`、`interactive_shells_are_bare_shell_invocations_only`、`plan_skips_plain_commands_but_revives_agents_and_interactive_shells`。
  - Integration：`wells-app/tests/team_revive.rs::revive_team_brings_back_children_started_inside_the_team_as_members`（spawn 時繼承與登記、daemon 重啟後只帶回當時活著的成員、經 `team_member_sessions` 確認都在團隊下、parent 指向新 lead、`sleep` 指令不被重跑並顯示在摘要中）。
