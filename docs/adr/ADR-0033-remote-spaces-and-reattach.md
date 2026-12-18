# ADR-0033: 遠端 Space、機器範圍的 session 鍵與斷線不重送輸入（F44）

- **Status**: Accepted
- **Date**: 2026-12-19
- **Related Features**: `F44`（建立在 `F14`／ADR-0009、`F43`／ADR-0024、`F27`／ADR-0017／ADR-0029、`F40`／ADR-0030、`F41`／ADR-0031 之上）

## Context
ADR-0017 讓 `WorkspaceSpace` 帶有 `machine` 欄位，但 App 只連本機 daemon：建立遠端 Space 時直接跳過 spawn，遠端 Space 內的窗格只是一個空殼。F44 要求從 App 在遠端機器建立工作、顯示連線狀態、睡眠或斷網後重新掛接，並且：

- 同名（或同 id、同短位址 `t1`）的本機與遠端 session 絕不可混用。
- 遠端工作在斷線期間持續執行；斷線期間打的字不得在重連後重送。

審查既有程式後發現的問題：

1. App 的狀態完全以 session id 為鍵。`reconcile_sessions` 會清掉「本機清單中不存在」的所有窗格綁定，因此一旦遠端窗格存在，本機每 750 ms 的 `session.list` 就會把它清空；`SessionRemoved` 依 id 清除窗格，會誤清同 id 的遠端窗格；關閉窗格時的「無人參照即終止」（ADR-0028）以 id 在本機查詢，可能終止同 id 的本機 session。
2. 本機 `AppBackend` 斷線時會把 `SendText`／`QuickReply` 放進佇列，重連後重播；RPC 中途斷線時 `rpc_or_retry` 也會把同一個指令重送。這違反「斷線期間不重送輸入」，也可能讓已送達的文字重複送出。
3. 遠端連線機制已存在：`wells machine connect`（ADR-0009）以 `ssh -N -L` 把遠端 daemon socket 轉發到本機 `m-<alias>.sock`，由 `ensure_machine_tunnel` 在背景啟動共用的監督器並自行重連。ADR-0025 的 stdio 傳輸只承載單次非 PTY 執行，不支援長連線 JSON-RPC 與 attach 串流。
4. `stop_machine_tunnel` 結束舊監督器後無條件刪除 PID 檔；若此時已有新監督器寫入自己的 PID，該檔被刪，下一次 `ensure_machine_tunnel` 會再啟動一個監督器，舊的成為孤兒。

## Options Considered
1. **在 daemon 端做聯邦**：本機 daemon 代理所有遠端 session。App 只需一條連線，但 daemon 需要理解遠端、重寫 session id 並轉送 attach 串流，等同重做 ADR-0009 的路由，且違反 daemon 不懂版面的原則（ADR-0030）。
2. **在 App 把遠端 session id 改寫成 `<alias>:<id>` 後併入本機清單**：改動看似小，但所有 RPC、attach、kill 都要再拆回原 id，任何遺漏都是混用；短位址與名稱仍會撞名。
3. **每台機器一個 `AppBackend` 工作執行緒，經既有轉發 socket 連線；App 狀態以 `(machine, session)` 為鍵，遠端 session 存在獨立的清單**：沿用既有 JSON-RPC、attach 與 ADR-0009 的監督器，不改協定；隔離由型別與範圍檢查保證。

## Decision
採用選項 3。

1. **連線（`wells-app::remote::{tunnel, hub}`）**：`RemoteHub` 依版面中出現的遠端 alias 啟動或停止連線；每條連線是一個 `AppBackend`，以 `AppBackendConfig::for_remote` 建立：socket 為該機器的 `local_socket`、不自動啟動 daemon、不讀寫本機歷史。每次連線前呼叫 `ensure_machine_tunnel`（與 CLI 共用同一個監督器與 PID 檔），接著先送 `server.status` 檢查協定：主版本不同即回報「Protocol mismatch … Run `wells machine upgrade <alias>`」並視為未連線，不送任何 session RPC。未註冊的 alias 在 Space 對話框直接拒絕；版面中殘留的未知 alias 狀態為 `unavailable`，每 5 秒重新讀取註冊表。
2. **重連與退避（`remote::link`）**：遠端連線失敗以 `ReconnectBackoff` 250 ms 起倍增、上限 10 s 重試；本機維持固定 200 ms。成功連線即重設。重連後沿用既有 `desired_panes` 機制重新 `session.attach` 同一個遠端 session，遠端程序不受影響。
3. **連線狀態**：`LinkStatus` 為 `connecting`／`connected`／`disconnected`（含嘗試次數與最後錯誤，錯誤訊息壓成單行並截斷 240 字）／`unavailable`。後端新增 `BackendEvent::LinkFailed` 回報連線、轉發與協定錯誤。狀態顯示在頂端 Space 標籤（彩色圓點，tooltip 附詳細錯誤）、遠端窗格右上角（`⇄ alias · 狀態`，未連線時附錯誤）、遠端 Space 側欄標題，以及 `wells desktop state`（`space.machine`、`session.machine`、`machines[]`）。
4. **機器範圍的鍵（`remote::scope`、`layout_scope`、`remote::state_ext`）**：
   - `MachineScope::{Local, Remote(alias)}` 由 Space 的 `machine` 決定（空白與 `local` 視為本機，alias 一律小寫）；`SessionKey { scope, id }`。窗格的 scope 就是所在 Space 的 scope。
   - `WorkspaceLayout` 的 `retain_sessions`、`remove_session(_panes)`、`find_pane_by_session`、`space_for_session`、`mounted_session_ids` 改為只看本機 Space；遠端用 `*_in(scope, …)`／`find_pane_by_key`。`AppState::remote_sessions` 依 alias 保存遠端清單，`session_for_pane_scoped`／`session_by_key` 依窗格 scope 查詢。Inspector、Quick Reply、已讀標記、attention 只作用於本機 session。
   - 後端事件帶有來源 scope；窗格事件只套用在同 scope 的窗格（`pane_event_accepted`）。窗格指令（attach、resize、輸入、spawn、kill）依窗格 scope 路由；被移除的窗格對所有連線送 detach。
   - 綁定一律經 `assign_and_attach_key`，scope 不符就拒絕。分頁不可在不同機器的 Space 之間移動（`MoveTabOutcome::MachineMismatch`）。點擊 `<alias>:tN` 只在該機器的清單解析；在遠端 Space 開啟本機 session 會先切回本機 Space。Agent 啟動器只在本機執行，遠端 Space 中改提示使用 ⌘T。
5. **輸入不排隊、不重送（`remote::input_policy`）**：
   - 離線時：`SendRawInput`、`SendText`、`QuickReply` 一律丟棄並送出 `BackendEvent::InputDropped`；本機與遠端相同（修正上述第 2 點）。
   - RPC 中途斷線：輸入類指令不重試，提示「可能未送達」；遠端的 spawn 也不重試（遠端可能已建立 session），改回報失敗。本機 spawn 與 kill 等非輸入指令維持原本的重試。
   - 已連線但窗格串流尚未重新掛接時的鍵入同樣丟棄並提示。
   - App 在送出前就依 `pane_input_decision(scope, 連線中, 窗格已附著)` 判斷；被丟棄時於該窗格顯示 6 秒提示並寫入狀態列，同一訊息連續出現不重複寫狀態列。
   - 遠端 Space 的新窗格在連線中送出 spawn；連線失敗時立即回報「`<alias>` is disconnected」，不留待重連後執行。
6. **監督器 PID 檔修正（`wells-core::machine`）**：`stop_machine_tunnel` 只在 PID 檔仍是被停止的那個 PID 時才刪除，避免刪掉新監督器的 PID 檔而產生孤兒。

## Consequences
- **Positive**：遠端 Space 可直接開 shell、分割、開分頁並在斷線後自動掛回；同 id／同名／同短位址的本機與遠端 session 在版面、清單、事件、輸入與終止上互不影響；斷線期間的輸入不會在之後意外送達。
- **Trade-offs / Risks**：
  - 遠端 session 不進 attention 追蹤、通知、Inspector、Team 與 History；遠端 Space 的側欄只列該機器的 session 清單。這些仍以本機 daemon 為準。
  - 遠端 Space 的版面（含 session 綁定）仍存在本機 daemon 的共享版面（ADR-0030），其他客戶端看得到綁定，但要自己連線該機器才看得到內容。
  - 斷線期間鍵入的內容會遺失，使用者需在重新顯示 LIVE 後再輸入；這是刻意的取捨。
  - 協定檢查在每次連線時多一次 `server.status` 往返。
- **Verification**：
  - Unit tests：`remote::scope`（scope 正規化、鍵相等性、`alias:target` 解析含未知前綴與空目標、事件 scope 過濾）、`remote::sessions`（單機查詢、前綴歧義、本機鍵不命中、事件只影響回報的機器、遠端短位址解析）、`remote::link`（狀態轉移、錯誤截斷、退避倍增與重設）、`remote::input_policy`（離線丟棄輸入、遠端 spawn 立即失敗、輸入不重播、窗格輸入決策）、`remote::tunnel`（協定不符提示、未知 alias、轉發 socket 路徑）、`remote::hub`（事件驅動狀態、未知 alias 拒收指令）、`remote::state_ext` 與 `layout_scope`（同 id 窗格對應、本機 reconcile／移除不碰遠端、斷線只脫離該機器、分頁不可跨機器）、`backend`（離線佇列只留非輸入指令、遠端設定、斷線中途的輸入與遠端 spawn 不重送）、`ui::remote_ui_tests`（斷線只脫離遠端窗格並丟棄輸入、本機移除同 id 保留遠端窗格、跨 scope 窗格事件被忽略、關閉遠端窗格不終止本機同 id、`desktop.state` 帶 machine 與連線狀態、Space 對話框拒絕未知機器）。
  - `TestSandbox` 整合測試：`crates/wells-cli/tests/remote_spaces_cli.rs` 以第二個隔離 daemon 當遠端、離線 stub `ssh` 做真實 `-N -L` 轉發，經 `ensure_machine_tunnel` 與 `wells machine connect` 監督器連線：遠端 spawn、同名本機與遠端 `worker` 互不收到對方輸入、停止隧道並模擬斷網後輸入被丟棄、遠端程序 PID 不變、恢復網路後自動重連並重新掛接同一 session、斷線期間的輸入在重連後沒有出現、遠端 spawn 失敗回報、測試結束沒有殘留隧道程序；另以假 daemon 回報 `99.0.0` 驗證協定不符被拒且從未視為已連線。`crates/wells-app/tests/app_daemon_sync.rs::input_sent_while_local_daemon_is_down_is_dropped_and_never_replayed` 驗證本機斷線期間的 `SendText`／`QuickReply`／鍵入在重連後不會送達。
