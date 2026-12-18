# F44 — 遠端空間與終端重連

- **Status**: `done`
- **Dependencies**: F40, F43

## Definition of Done

- [x] 遠端建立空間和工作、顯示連線狀態並於睡眠後重新掛接
- [x] 同名本機及遠端工作不可混用，遠端持續執行且斷線期間不重送輸入
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## 驗收結果

- **ADR**：審查 ADR-0009（SSH 轉發與聯邦路由）、ADR-0017／ADR-0029（Space）、ADR-0024（機器管理）、ADR-0025（stdio 傳輸只承載單次執行）、ADR-0028（關閉即終止）、ADR-0030（共享版面）、ADR-0031（桌面端點）後新增 [ADR-0033](../docs/adr/ADR-0033-remote-spaces-and-reattach.md)，並登錄於 `docs/adr/README.md`。
- **審查時發現並修正**：
  - 本機 `session.list` 對帳會清掉所有「本機不存在」的窗格綁定、`SessionRemoved` 依 id 清除窗格、關閉窗格時依 id 在本機判斷是否終止——遠端窗格一旦存在就會被清空，或誤終止同 id 的本機 session。改為以 `(machine, session)` 為鍵，本機操作只作用於本機 Space。
  - 本機 daemon 斷線時 `SendText`／`QuickReply` 會排隊並在重連後重送，RPC 中途斷線也會重試。改為丟棄並提示，永不重送輸入。
  - `stop_machine_tunnel` 無條件刪除 PID 檔，與正在重連的 App 競爭時會刪掉新監督器的 PID 檔，導致下一次再啟動一個監督器、舊的成為孤兒（整合測試每次都留下一組 `wells machine connect` + `ssh`）。改為只刪除仍屬於被停止 PID 的檔案。
- **實作**：
  - `wells-app::remote`：`scope`（`MachineScope`、`SessionKey`、`alias:target` 解析）、`sessions`（各機器 session 清單與短位址解析）、`link`（連線狀態、遠端退避 250 ms→10 s）、`input_policy`（離線與斷線中途的指令處置）、`tunnel`（載入機器、`ensure_machine_tunnel`、協定檢查）、`hub`（每台機器一個 `AppBackend`）、`state_ext`；`layout_scope`。
  - `backend.rs`：`AppBackendConfig::for_remote`、`BackendEvent::{LinkFailed, InputDropped}`、連線前協定檢查、離線處置改走 `input_policy`。
  - UI（`ui/remote_ui.rs`、`ui/remote_view.rs`）：窗格指令依 Space 機器路由、遠端事件處理、Space 標籤狀態圓點、遠端窗格 `⇄ alias · 狀態` 與「輸入未送出」提示、遠端 Space 側欄列出該機器 session；Space 對話框拒絕未註冊機器；分頁不可跨機器移動；Agent 啟動器在遠端 Space 提示改用 ⌘T。
  - `wells desktop state`：`space.machine`、`session.machine`、`machines[]`（alias、state、label、last_error），文字輸出新增 `machine` 行。
- **實際執行**（2026-12-19，`main`）：
  - `cargo fmt --all -- --check`：通過
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過，0 警告
  - `cargo test --workspace`：816 passed，0 failed
  - 新增單元測試（wells-app）：`remote::scope` 7、`remote::sessions` 5、`remote::link` 6、`remote::input_policy` 5、`remote::tunnel` 3、`remote::hub` 2、`remote::state_ext` 6、`layout_scope` 5、`backend` 4（並改寫離線佇列測試：輸入不再入列）、`ui::remote_ui_tests` 6（gpui 視窗：遠端斷線只脫離遠端窗格並丟棄輸入、本機移除同 id 保留遠端窗格、跨 scope 窗格事件被忽略、關閉遠端窗格不終止本機同 id、`desktop.state` 帶機器與狀態、對話框拒絕未知機器）。
  - `cargo test -p wells-cli --test remote_spaces_cli`（TestSandbox，第二個隔離 daemon 當遠端，離線 stub `ssh` 做真實 `-N -L` 轉發，經 `ensure_machine_tunnel` 啟動 `wells machine connect` 監督器）2/2，連續執行 3 次皆通過：
    - 遠端 spawn 進窗格並掛接；本機與遠端同名 `worker` 各自 spawn，輸入 `hello-remote` 只出現在遠端。
    - 建立 `network-down` 並停止隧道：收到 `Connected(false)`，斷線期間的鍵入與 `SendText` 回報 `InputDropped`（`gpu is disconnected … never replayed`），之後回報 `LinkFailed`；遠端 session PID 不變。
    - 移除 `network-down`：自動重連、同一窗格重新收到同一 session 的快照、PID 仍不變；再輸入 `after-reconnect` 被回顯，而 `typed-while-offline`、`sent-while-offline` 從未出現在遠端輸出。
    - 遠端不存在的工作目錄回報 `Spawn failed`；結束時沒有殘留的隧道程序。
    - 假 daemon 回報協定 `99.0.0`：`LinkFailed` 內容為「Protocol mismatch with old … Run `wells machine upgrade old`」，新窗格 spawn 立即回報 `old is disconnected`，從未出現 `Connected(true)`。
  - `cargo test -p wells-app --test app_daemon_sync input_sent_while_local_daemon_is_down_is_dropped_and_never_replayed`：本機 daemon 未啟動時送出的 `SendText`、`QuickReply`、鍵入各回報一次 `InputDropped`；daemon 啟動並建立同名 `worker` 後重連，只有連線後送出的 `online-text` 被回顯。
- **未納入**：遠端 session 不進 attention／通知、Inspector、Team、History 與 Agent 啟動器（遠端 Space 以 ⌘T 開 shell）；遠端的 Space 版面仍存於本機 daemon 的共享版面。CLI 端仍沒有遠端 PTY spawn（`wells exec --machine` 只做非互動執行）。
