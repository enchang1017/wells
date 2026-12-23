# F75 — 團隊復原修正、死亡成員顯示與 History 自動命名

- **Status**: `done`
- **Dependencies**: F16（Team 與 Revive）、F20（GPUI History）、F22（Team workspace）、F39（復原紀錄）、F59（provider 歷史）
- **ADR**: [ADR-0052](../docs/adr/ADR-0052-team-revive-selection-and-session-auto-titles.md)、[ADR-0053](../docs/adr/ADR-0053-team-membership-follows-spawn.md)

## 目標

1. History › Teams 的「Revive Team」要真的把團隊帶回來，失敗要說得出原因。
2. 被 kill 的成員仍留在團隊裡，Dashboard 與 Flow 要看得到（變暗、標示結束）。
3. Revive Team 只帶回團隊倒下時還活著的成員；使用者手動 kill/remove 的不復原，摘要說明略過幾位。
4. History 的 session 自動命名：第一條 prompt 或 shell 指令，否則 agent + 資料夾；明確名稱優先，搜尋也比對。

## 根因（#1）

整合測試 `repro`（daemon 重啟後復原含一個已移除資料夾的成員、兩個同名成員）重現：
`["Revive team Crew partial error: … duplicate session name: dup", "Revive team Crew partial error: … working directory does not exist …", "Revived team Crew: 2 started (0 running)"]`。

- `crates/wells-app/src/backend.rs` `handle_revive_team`（原 1948–2037 行）：對 `member_session_ids` 裡每一個歷史成員都重開，包含使用者已手動 kill/remove 的；每個失敗只送一則 Banner（原 2018 行），接著被最後的摘要 Banner（原 2034 行）覆蓋，使用者只看到「N started」。找不到紀錄的成員直接 `continue`（原 1964 行）。
- 失敗來源：成員的 cwd（例如已合併後刪除的 `.worktrees/fXX`）不存在 → `-32602`；名稱已被別的 session（含先前同名成員）占用 → `-32002`；有原生 hash 時 `AgentRegistry::build_resume_command_for`（`crates/wells-core/src/adapters.rs` 原 382 行）把已解析的絕對路徑換成裸指令名 `claude`，daemon 的 PATH 沒有它時無法啟動。
- CLI `handle_team_revive`（`crates/wells-cli/src/team.rs`）有相同的選擇邏輯。

## 根因補充（使用者回報：復原的成員變成 Standalone、帶回的是早已死掉的成員）

整合測試 `revive_team_brings_back_children_started_inside_the_team_as_members` 修正前重現：lead 以 `wells run --bg`（只有 parent）與 `wells run --team` 開的 worker 在 daemon 重啟後都沒有被帶回，banner 為 `Revived team Crew: 1 started, 1 skipped (manually stopped)`。

- `crates/wells-core/src/server.rs` 的 `session.spawn` 處理只呼叫 `SessionManager::spawn`，不寫 `TeamRecord.member_session_ids`；`wells run --team` 的 session 只有 `meta.team_id`。
- `crates/wells-cli/src/main.rs` `Commands::Run` 只把 `WELLS_SESSION_ID` 當 parent，不帶團隊；這類子工作沒有 `meta.team_id`，Dashboard 歸為 Standalone，單獨 Revive 時也是 Standalone。
- 團隊紀錄因此只剩早期加入、後來被關掉的成員，舊版 Revive Team 只帶回它們。

修正見 ADR-0053：daemon spawn 繼承 parent 的團隊並登記成員；Revive Team 另外帶回未登記但與團隊一起倒下的 session。Revive Team 只重新啟動 agent 與互動 shell，一般指令（`cargo build`、部署腳本）不重跑，摘要顯示「N skipped (command, not an agent)」。

## 範圍

- `wells_core::team_revive`：成員結束原因分類、復原計畫、名稱避讓、摘要。
- app 與 CLI 的 Revive Team 改用共用計畫；app 用登入 PATH 解析執行檔。
- Dashboard／Flow 補上 History 中的死亡成員。
- `SessionRecord.auto_title` 與 daemon 輸入擷取；`record_title` 顯示順序；History Sessions／All 與搜尋。

## Definition of Done
- [x] ADR-0052（Accepted）與 ADR 索引。
- [x] 單元測試：`team_revive::tests`（結束原因分類、復原計畫、名稱避讓、parent 重新對應、摘要、原生 hash 保留絕對路徑）、`session_title::tests`（輸入重建、標題正規化、顯示順序）、`persist::tests::set_auto_title_persists_once_and_survives_later_events`、`provider_history::tests::merged_titles_use_auto_title_then_imported_prompt_then_agent_and_folder`、`state::tests::history_titles_use_auto_titles_and_search_matches_them`、`ui::team_model::ended::tests::dashboard_team_adds_dead_members_from_history_dimmed_with_titles`。
- [x] 整合測試：`wells-app/tests/team_revive.rs`（`revive_team_after_daemon_restart_skips_members_the_user_killed`、`revive_team_reports_missing_folders_and_renames_taken_names`）、`wells-core/tests/session_auto_title.rs`（`daemon_persists_first_typed_or_sent_line_as_auto_title_once`）；`app_backend_loads_history_inspector_and_revives_session_and_team` 改為驗證手動 kill 的成員不會被 Revive Team 帶回。
- [x] ADR-0053：spawn 繼承團隊與登記；單元測試 `unregistered_sessions_include_tagged_and_descendants_but_not_other_teams`、`plan_revives_unregistered_children_that_went_down_with_the_team_only`、`interactive_shells_are_bare_shell_invocations_only`、`plan_skips_plain_commands_but_revives_agents_and_interactive_shells`；整合測試 `revive_team_brings_back_children_started_inside_the_team_as_members`。
- [x] pre-commit（fmt、clippy、unit、integration）通過。

## 已知限制
- 自行結束（exit 0）的成員仍會被復原；只有手動 kill/remove 會被排除（見 ADR-0052）。
- 原生 hash 復原仍只帶 `--resume <hash>`，不保留原指令的其他旗標。
- 舊的 History 紀錄沒有 `auto_title`，顯示 task summary、已匯入的 provider 標題或 `<Agent> · <資料夾>`。
