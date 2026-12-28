# ADR-0064: App 內一鍵重啟過期的本機 daemon：使用者勾選要保留的 session、先優雅後強制、以 `recovered_from_session_id` 重綁 pane（F88，延伸 ADR-0023）

- **Status**: Accepted
- **Date**: 2026-12-28
- **Related Features**: `F88`（建立在 F39／ADR-0023 的 `session.preserve`／啟動時自動恢復之上）

## Context

App 更新後（例如升到 0.4.4），舊 daemon（例如 0.4.2）刻意繼續執行，讓 session 不中斷。App 會顯示「Daemon is a different build …」警告，要求使用者自己跑 `wells server stop --force` 再重開 Wells。問題：

1. 直接停止 daemon 會結束所有 session。要保住 session，使用者必須事先對每個 session 執行 `wells preserve <t> --on`，很少人知道。
2. `session.preserve`／`session.recover` 自 F39 就存在，舊 daemon 也支援。daemon 停止時，已保留的 session 會被標成 `interrupted_by_daemon`，新 daemon 啟動時在接受連線前自動恢復（`recover_on_startup`），新 session 保留名稱、取得新 ID，`session.preserve` 查詢結果帶 `recovered_from_session_id`。
3. App 的 backend 迴圈只在「還沒見過 daemon」時自動啟動 daemon；斷線後只會等待重連，不會自己啟動新的。
4. Pane 以 `session_id` 綁定 session。新 daemon 的 session ID 全部不同，重連後 `SessionsReplaced` 會清掉所有綁在舊 ID 的 pane。
5. 遠端連線有自己的升級流程（F79），不能由本機 app 停掉遠端 daemon。

另外，在實作中發現：`spawn_detached_daemon_with_env` 啟動 daemon 後直接 `drop(child)`，沒有回收子行程。對長駐的 app 而言，它自動啟動的 daemon 結束後會成為 zombie，`kill(pid, 0)` 仍回報存活，造成兩個後果：`stop_daemon` 等到逾時；新 daemon 的恢復邏輯以為舊 daemon 還活著，跳過所有保留的 session。

## Options Considered

1. **只改警告文字**：成本最低，但使用者仍可能失去 session。
2. **新增 daemon RPC（例如 `server.restart`），由 daemon 自己 re-exec**：可以做到原子重啟，但舊 daemon（0.4.2）沒有這個 RPC，正是要解決的情境用不到；也牽動協定版本。
3. **App 端組合現有 RPC（採用）**：`session.preserve` 查詢／開關 → `server.shutdown`（`stop_daemon`）→ 重新允許自動啟動 → 重連後以 `session.preserve` 查詢取得 `recovered_from_session_id` 重綁 pane。全部是 F39 起就有的 RPC，舊 daemon 可用，不改協定。

## Decision

### 範圍

- 只對本機連線提供。按鈕只在本機 backend 的版本警告上出現（`restart_offered(LinkKind::Local, warning)`）；backend 收到遠端連線的重啟指令一律拒絕。
- 警告文字改為提到按鈕，同時保留 CLI 指令作為後備：`Click Restart daemon, or run \`wells server stop --force\` and reopen Wells.` 遠端警告文字不變。

### 流程

1. 按下「Restart daemon」→ backend 列出執行中的 session，逐一以 `session.preserve`（`preserved: None`，只查詢）取得目前是否保留、`last_cwd`、恢復指令。
2. App 顯示確認視窗，每個 session 一列、預設全部勾選，說明會發生什麼：agent 有已知對話 → `conversation resumes`；agent 沒有 → `agent starts a new conversation in <dir>`；shell → `reopens in <dir>; the running program ends`。沒有 session 時只顯示簡單確認。
3. 確認後：
   - 對勾選且尚未保留的 session `session.preserve on`；對**取消勾選但原本已保留**的 session `session.preserve off`（確認視窗是唯一的真相，取消勾選代表不要帶回來）。任何一筆失敗即中止、**不停止 daemon**，並把這次已變更的保留狀態復原；復原失敗的 session 會列在錯誤訊息中。
   - `stop_daemon(force: false, 10 s)`；逾時才 `stop_daemon(force: true, 5 s)`。先優雅，讓 PTY 子行程收到 SIGTERM、恢復紀錄寫完；強制只是後備，避免卡住的 daemon 讓按鈕永遠轉圈。
   - 把 `saw_daemon` 設回 `false`、重設 `AutostartGate`，讓 backend 下一次連線時以 `resolve_wells_cli_binary()`（app 旁邊打包的 `wells`）自動啟動新 daemon。若自動啟動失敗，回報錯誤並說明保留的 session 會在下一次有 daemon 啟動時回來。
4. 重連並取得 `session.list` 後、送出 `SessionsReplaced` **之前**，backend 對每個執行中的 session 查詢 `recovered_from_session_id`，把舊 ID 對應到新 ID：
   - backend 內部的 `desired_panes` 依對應改寫，沒被恢復的舊目標移除；
   - 送出 `DaemonRestart(Finished(report))`，UI 先把本機 Space 中綁在舊 ID 的 pane 改綁新 ID，再處理 `SessionsReplaced`，pane 因此不會被清空，並自動重新 attach。
5. 重新比對版本；仍不相符（例如 socket 被別的 `wells` 搶先佔用）時，結果訊息明確指出「another process may own the socket」並附上警告。
6. 結果橫幅：`Daemon restarted: N sessions restored.`，加上未恢復的 session 與原因（`not selected`、`the new daemon did not recover it`）。執行中按鈕停用並顯示進度文字。

### 以 `recovered_from_session_id` 重綁而非名稱

名稱可能重複或在恢復時被改成 `<name>-recovered`；沒有名稱的 session 只能靠 ID。`recovered_from_session_id` 由 daemon 在恢復時寫入，是唯一可靠的舊→新對應，而且舊 daemon 寫的恢復紀錄就足以讓新 daemon 產生它。

### 回收 daemon 子行程（wells-core）

`spawn_detached_daemon_with_env` 在確認 daemon 可用後，改為在背景執行緒 `child.wait()` 回收子行程，取代 `drop(child)`。CLI `wells server start` 很快結束，影響可忽略；長駐的 app 不再留下 zombie，`stop_daemon` 與恢復邏輯的存活判斷因此正確。daemon 仍在自己的 process group（`process_group(0)`），不改變 re-exec 紀律。

## Consequences

- **Positive**：一鍵、可預期地換成 app 打包的 daemon，使用者明確決定保留哪些 session；不新增 RPC、不改協定，舊 daemon 也適用；pane 自動接回恢復後的 session。
- **Trade-offs / Risks**：
  - shell 的前景程式會結束（恢復只重開 shell 或重跑原指令），確認視窗明說。
  - 若在 app 之外有其他行程搶先啟動另一個 build 的 daemon，app 只能偵測並提示，不會再次停止它。
  - 確認視窗顯示之後才啟動的 session 不在清單中，會照一般行為結束。
  - 取消勾選已保留的 session 會關閉它的保留設定。
- **Verification**：
  - Unit（`wells-app::daemon_restart`）：預設全選、取消勾選、保留／取消保留計畫、每列說明文字、本機／遠端按鈕顯示、舊→新對應與遺失、backend pane 目標改寫、本機 Space 重綁（遠端 Space 不動）、結果摘要、UI 狀態機。
  - GUI（`ui::daemon_restart_tests`）：按鈕出現與消失、確認視窗勾選／取消、確認後按鈕停用、完成後 pane 重綁與結果橫幅。
  - Integration（`crates/wells-app/tests/daemon_restart.rs`，`TestSandbox`）：沙盒 daemon 由 backend 自動啟動；保留失敗時中止且 daemon 未換、保留狀態已復原；勾選一個、取消一個 → 停止 → 自動啟動新 daemon（新 PID）→ 只有勾選的 session 回來、`recovered_from_session_id` 正確、pane 1 重新 attach 到新 ID；整個重啟需在優雅逾時的一半內完成（鎖住 zombie 回收）；零孤兒。
