# F57 — 開發工具與本機環境面板

- **Status**: `done`
- **Dependencies**: F48, F49
- **ADR**: [ADR-0044](../docs/adr/ADR-0044-dev-tools-panel.md)

## Definition of Done

- [x] 支援 ⌘⇧K 唯讀叢集檢視及本機服務、資源、日誌與追蹤入口
- [x] 未配置時不自動連線。測試權限不足、資訊遮蔽、斷線與取消
- [x] 補齊單元與 TestSandbox 整合測試，記錄對照原工作流的驗收結果。

## 與現行行為的對照

原本在 Wells 裡看叢集或本機環境，要另開一個終端機分頁自己打 `kubectl get pods -n …`、`kubectl logs`、`lsof -iTCP -sTCP:LISTEN`、`docker ps`、`top`，daemon 日誌要自己 `tail` `WELLS_LOG_DIR`，追蹤連結存在瀏覽器書籤。F57 新增 ⌘⇧K 開發工具頁與可停駐的 `devtools` 面板，在同一處以唯讀方式看這些資訊。原本的終端機工作流不變；⌘K（清除終端機）、⌘⇧J、⌘⇧G 等既有快捷鍵不受影響。`wells desktop state` 多一行 `devtools`。

## 驗收（2026-12-20）

決策記錄於 [ADR-0044](../docs/adr/ADR-0044-dev-tools-panel.md)（延伸 ADR-0034～ADR-0037、ADR-0043）。

- **入口**：⌘⇧K（`devtools.open`，Global）開關整頁浮層，Esc 關閉；⌘⇧K 原本未綁定，與既有預設快捷鍵沒有衝突（keymap 註冊表測試檢查）。內建面板 `devtools`（Dev Tools，右／下／左停駐區）經 F49 `PanelRegistry` 註冊，與其他面板堆疊，顯示各來源摘要與「Open Dev Tools ⌘⇧K」。`panel.focus --param panel=devtools` 可加入目前版面。
- **選擇加入**：`<config_dir>/devtools.json`（`WELLS_CONFIG_DIR`，預設 `~/.config/wells`）的 `kubernetes`、`docker` 預設皆為 false。啟用方式：頁面首次使用卡片的「Enable read-only Kubernetes／Docker」、Settings › Workspace 的「Dev tools (read-only)」開關、`wells desktop run devtools.enable_source --param source=kubernetes|docker`。未啟用時不執行 `kubectl`／`docker`。找不到 kubeconfig（`KUBECONFIG` 或 `~/.kube/config`）時，也不會啟動 `kubectl`。本機的 `lsof`、`ps`、`sysctl`、`vm_stat`、`df` 只在 Local services／Resources 區段或面板顯示時執行。
- **唯讀保證**：`wells_app::devtools::policy::check_argv` 是純函式白名單，每次執行前檢查。只允許 `kubectl config get-contexts --output=name`、`config current-context`、`get namespaces|pods|deployments|services|events --output=json`、`get secrets --output=name`、`describe pod|deployment|service`、`logs --tail=N [--container=]`，旗標限 `--context=`、`--namespace=`、`--request-timeout=`、`--output=`、`--tail=`、`--container=`。`docker` 只允許 `ps --format={{json .}}`、`logs --tail=N`、`inspect`。選 context 時每次呼叫都帶 `--context=`，不改 kubeconfig。
- **執行**：`runner::run_tool` 依白名單、登入 PATH、F56 的 `run_cancellable_capped`（新增可設定的輸出上限）執行。每個程序在自己的程序群組裡，stdin 為 `/dev/null`，期限 10 秒（`kubectl` 另帶 `--request-timeout=8s`），輸出上限 8 MiB；取消或逾時時 SIGTERM 後升級 SIGKILL 整個群組。背景工作各有取消權杖與世代編號，新的同類工作會取消舊的，過期結果丟棄；頁首 Cancel 與 `devtools.cancel` 取消全部。
- **灰色狀態**：off、not installed、no kubeconfig、forbidden（RBAC／Unauthorized）、unreachable（連不上、逾時）、cancelled、failed，各有一行說明。只有某資源被 RBAC 拒絕時只灰掉該段；第一個呼叫就連不上時整個載入停止，不會逐一等完逾時。
- **遮蔽**：沿用 F59 `redact_secrets`。另外遮蔽 `kubectl describe` 的 `Environment:` 值（保留 `<set to the key …>`、`(v1:…)` 參照）與 `docker inspect` 的 `Config.Env` 值。事件訊息與每行日誌截到 1000 字元後遮蔽。Secret 只列名稱。整頁浮層是 `wells desktop screenshot --redact` 的 `devtools` 區域。
- **各區段**：
  - Kubernetes：contexts（★ 為目前）、namespaces、pods（READY／STATUS／RESTARTS／AGE，CrashLoopBackOff、Terminating 標色）、deployments、services、Secret 名稱、最近 50 筆事件，Pod 的 Describe 與 Logs（300 行，Follow 每 3 秒重讀）。
  - Local services：LISTEN 連接埠（程序、pid、位址），只綁本機或 `*` 的可按 Open 開 `http://localhost:<port>`。Docker 容器可看 Logs、Inspect。
  - Resources：CPU、記憶體、`/` 磁碟，以及每個執行中 Wells session 以 daemon 的 pid 為根的程序樹，每 5 秒更新。
  - Logs & traces：`WELLS_LOG_DIR` 的檔案尾端（400 行、512 KiB、可篩選）。使用者的 log entries 是檔案或連結，存於 `devtools.json`，由 `devtools.add_entry`／`devtools.remove_entry` 管理。連結限 `https://`（`http://` 只允許 localhost）、不得含帳密，只交給瀏覽器開啟，Wells 從不抓取。
- **動作**：`devtools.open`、`devtools.refresh`、`devtools.enable_source`、`devtools.select`、`devtools.logs`、`devtools.describe`、`devtools.cancel`、`devtools.open_link`、`devtools.add_entry`、`devtools.remove_entry`。`wells desktop state` 的 `devtools` 欄位，例如 `open:kubernetes kubernetes=ready docker=off ports=ready context=dev namespace=default`。
- **文件**：`crates/wells-cli/assets/SKILL.md` 新增 Dev Tools 段落；`docs/herdr-migration.md` 新增「herdr-app dev tools (⌘⇧K)」列（partial），partial 14 → 15；`README.md` 快捷鍵表新增 ⌘⇧K。

### 對照原工作流

1. `kubectl config get-contexts` → 選 context → `kubectl get pods -n web`：頁面列出 contexts（★ 目前），點 context／namespace 即切換，不改 kubeconfig（GPUI 測試確認最後一個呼叫帶 `--context=prod`，且沒有任何 `use-context`）。支援。
2. `kubectl describe pod`、`kubectl logs [-f]`：Describe 與 Logs，環境變數值與權杖已遮蔽；`-f` 改為每 3 秒重讀尾端。部分支援。
3. `kubectl get events`、`get secrets`：最近事件；Secret 只列名稱，從不讀值（測試確認沒有 `get secrets --output=json`）。支援（刻意不顯示值）。
4. `lsof -iTCP -sTCP:LISTEN`、在瀏覽器開 `localhost:3000`：Local services 與 Open（假 `open` 收到 `http://localhost:3000`）。支援。
5. `docker ps`／`docker logs`／`docker inspect`：啟用 Docker 後可用，Env 值遮蔽。支援。
6. `top`／`ps` 看 agent 的子程序：Resources 以 session pid 為根的程序樹。部分支援（每 5 秒取樣，不是即時）。
7. `tail -f` daemon 日誌、開 Grafana／Jaeger 連結：Logs & traces 與連結項目。支援。
8. `kubectl exec`、`port-forward`、`delete`、`scale`、`docker stop`：刻意不支援（白名單拒絕，測試逐一確認）。

### 測試

- **Unit**（`cargo test -p wells-app --lib devtools::tests`）：19 passed。白名單（Wells 組出的每個 argv 都通過；`apply`、`delete`、`exec`、`port-forward`、`edit`、`scale`、`rollout`、`config use-context|view|set-context`、`get secrets --output=json|yaml`、`describe secret`、`-f`、`--follow`、`--kubeconfig`、`--as`、`--token`、`--server`、短旗標、重複旗標、非法名稱與 tail 全部拒絕；docker `rm|stop|kill|exec|run` 與 `lsof`／`ps`／`df`／`vm_stat` 其他參數拒絕）、被拒絕或未安裝時不啟動程序、取消後不啟動、kubeconfig 查找、kubectl／docker 失敗分類（且說明中的權杖會遮蔽）、pods／deployments／services／namespaces／secret 名稱／events 解析與排序上限、age 格式、describe／inspect／日誌遮蔽、`lsof`／`docker ps`／`ps`／`sysctl`／`vm_stat`／`df` 解析、程序樹節點與深度上限、日誌尾端與篩選、設定檔預設關閉、不可變更新、項目驗證、`.corrupt` 與較新版本。
- **GPUI**（`cargo test -p wells-app --lib ui::devtools_tests`）：4 passed，皆以 `FakeDevTools`（PATH 為假 CLI 目錄加 `/usr/bin:/bin`、`KUBECONFIG` 指向 fixture、`HOME` 指向 sandbox）。
  - `cmd_shift_k_opens_a_read_only_page_that_runs_nothing_until_kubernetes_is_enabled`：實際送出 `⌘⇧K`；首次使用卡片；切到 Local services 只呼叫假 `lsof` 一次，`kubectl`／`docker` 零次、設定檔不存在；點 Enable 後設定檔 `kubernetes: true`、pods 顯示、state 為 `kubernetes=ready … context=dev namespace=default`；點 prod context 後帶 `--context=prod`；再按 `⌘⇧K` 關閉。
  - `describe_logs_events_and_secrets_are_redacted_and_logs_can_be_followed_and_filtered`：describe 不含密碼與 `db.internal`；Secret 只有名稱；事件不含權杖；Pod 日誌 4 行皆無 Bearer 權杖與密碼；Follow 開啟；點篩選框輸入 `ready`；Esc 先離開篩選再關閉頁面。
  - `rbac_disconnects_cancel_stale_loads_and_missing_setup_are_grey_states`：`get pods` 被 RBAC 拒絕時只灰掉 Pods；unreachable；載入前取消顯示 cancelled 且沒有啟動 `kubectl`；連續切換 namespace 只採用最後一次、`--namespace=web` 從未執行；未知 context 與非法 namespace 回錯誤；缺 kubeconfig（`kubectl` 零次）、缺 `kubectl`、300 ms 逾時（假 CLI `exec /bin/sleep`）各為 no_config、not_installed、unreachable；關閉後為 `kubernetes=off`。
  - `local_ports_docker_resources_logs_entries_and_the_dock_panel`：`panel.focus devtools` 與面板按鈕開頁；Open 連接埠送出 `http://localhost:3000`，10.1.2.3 上的連接埠拒絕；Docker Inspect 遮蔽；測試程序自己的 pid 作為 session 根出現在程序樹；Wells 日誌 `token=[REDACTED]`；新增檔案與連結項目、拒絕非本機 http 與同時給 path／url、篩選、開啟連結、移除項目。
- **Integration**（`crates/wells-app/tests/devtools_sandbox.rs`，TestSandbox）：6 passed（約 0.6 秒）。
  - `kubectl_loaders_send_only_allowlisted_read_only_argv_to_a_fake_cluster`：contexts、snapshot、describe、logs 共 10 個呼叫全部通過白名單；context 每次帶 `--context=prod`；每個呼叫的 `KUBECONFIG|HOME` 都是 fixture 與 sandbox。
  - `rbac_and_disconnects_become_grey_states_without_retrying`：Secret 被拒絕時其餘照常；全部 forbidden；unreachable 時只呼叫一次就停止。
  - `missing_kubeconfig_kubectl_or_docker_daemon_are_explained_without_running_kubectl`：缺 kubeconfig 時 contexts、snapshot、describe、logs 都是 no_config 且 `kubectl` 零次；缺 kubectl；Docker daemon 未執行。
  - `timeouts_and_cancel_kill_the_hanging_process_group`：假 `kubectl` 以 `exec /bin/sleep 30` 卡住；300 ms 期限回 unreachable 並在 3 秒內返回；另一執行緒取消回 cancelled；兩次的 pid 都確認已結束。
  - `ports_and_docker_read_through_fakes_with_values_masked`：連接埠合併與可開啟判斷；容器、日誌與 inspect 遮蔽；非法 id 拒絕；docker 3 次、lsof 1 次，皆在白名單內。
  - `session_process_trees_come_from_the_daemons_pids`：真實 daemon 啟動 `sh -c '/bin/sleep 30 & wait'`，以 daemon 回報的 pid 建立的程序樹含 `sleep` 子程序，並有磁碟資料。
- **手動（隔離環境）**：以 scratchpad 內的 `HOME`、`WELLS_STATE_DIR`、`WELLS_LOG_DIR`、`WELLS_CONFIG_DIR`，與 `$TMPDIR` 內的 `WELLS_SOCKET` 啟動 debug 版 `wells-app`，沒有 `KUBECONFIG`，也不碰真實叢集。`devtools.open --param section=kubernetes` 為 `kubernetes=off`；`enable_source` 後為 `kubernetes=no_config`（kubeconfig 不存在，`kubectl` 不執行）；Local services 讀到本機 LISTEN 連接埠（`ports=ready`）；Resources 與 Wells 日誌正常；`add_entry` 拒絕 `http://grafana.example.com`，接受 https 連結並寫入 `devtools.json`；未知 context、未知來源、未監聽的連接埠都回錯誤（結束碼 1）。手動執行期間發現，修正前的版本在缺 kubeconfig 時，`devtools.logs --param source=pod` 仍會直接執行 `kubectl`。當時是在 scratch HOME 中執行，`kubectl` 改連預設的 `localhost:8080`，收到本機某服務的 404。現在 describe、logs、snapshot 也都先做與 contexts 相同的檢查，並補上整合測試。畫面外觀由 GPUI headless 測試涵蓋；沒有螢幕錄製權限，無法截圖。
- **`./scripts/verify.sh`**：6 個關卡全數通過。fmt、clippy（`-D warnings`）0 警告；unit／bin 918 passed（其中 `wells-app` lib 438、`wells-core` lib 342）；integration 227 passed；沒有殘留的 `/tmp/w-*`。

### 已知限制

- 依賴使用者安裝的 `kubectl`／`docker` 與其認證外掛；需要瀏覽器登入的 exec 外掛會在期限後顯示 unreachable，請先在終端機登入一次。
- Follow 是每 3 秒重讀尾端（300 行），不是 `kubectl logs -f` 串流，輸出很快時兩次讀取之間的行可能看不到。
- 只有 pods、deployments、services、events 與 Secret 名稱；沒有 StatefulSet、Job、CRD、metrics-server 的 Pod CPU／記憶體，也不能同時看多個叢集。namespace 晶片最多 40 個。一開始一律看 `default` namespace，不讀 context 自己設定的 namespace。
- 遮蔽是樣式比對，無法保證抓到所有秘密。
- Resources 的 CPU 是 `ps` 的 `%cpu` 總和除以核心數，只是估計值；只顯示本機 daemon 的 session，遠端機器的 session 不在內。
- 新增或移除 log entries 只能透過動作或直接編輯 `devtools.json`，頁面上沒有表單。
