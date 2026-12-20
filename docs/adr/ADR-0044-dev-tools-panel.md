# ADR-0044: 開發工具面板：選擇加入的唯讀叢集檢視、argv 白名單、可取消的有界執行與遮蔽輸出（F57）

- **Status**: Accepted
- **Date**: 2026-12-20
- **Related Features**: `F57`（延伸 ADR-0034、ADR-0035、ADR-0036、ADR-0037、ADR-0043）

## Context

Herdr 的使用者會在 agent 旁邊開一個終端機看 `kubectl get pods`、`kubectl logs`、`lsof -iTCP`、`docker ps`、`top`，以及 daemon 的日誌，再另外把 Grafana／Jaeger／Datadog 的追蹤連結存在瀏覽器書籤裡。F57 要在 Wells 裡提供一個入口（⌘⇧K）把這些看在同一頁，同時：

- Wells 不可以替使用者改變任何叢集、容器、kubeconfig 或程序。只要畫面上有按鈕可以 `delete`、`exec`、`scale`、`port-forward` 或 `config use-context`，agent 透過 `wells desktop run` 也就能按。
- 使用者沒有設定時不可以自己連線。很多人的 kubeconfig 指向正式環境，光是 `kubectl get` 也會在稽核紀錄留下痕跡，或觸發 SSO 登入。
- `kubectl describe pod` 會印出環境變數值，`docker inspect` 會印出 `Config.Env`，Pod 與 daemon 日誌常有 `Authorization: Bearer`、`password=`。這些不能原樣出現在畫面或 `wells desktop screenshot` 上。
- 叢集可能連不上、RBAC 可能只允許部分資源、exec 認證外掛可能卡住。UI 執行緒不能等，使用者要能取消，取消後不能留下孤兒程序。

## Options Considered

1. **直接連 Kubernetes API（client-go 式的 Rust client）**：不依賴 `kubectl`，但要自己處理各家雲端的 exec 認證外掛、OIDC、代理與 TLS 設定，也等於讓 Wells 自己持有叢集憑證。成本高，風險也高。
2. **嵌入一個終端機分頁跑 `k9s`**：功能完整，但它可以刪除與 exec，無法保證唯讀，也沒有遮蔽。
3. **用使用者自己的 `kubectl`／`docker`，只允許固定形狀的唯讀 argv，在背景有界執行並遮蔽輸出（採用）**。

## Decision

- **入口與版面**：新增內建面板 `devtools`（「Dev Tools」，可放右、下、左停駐區，經 F49 的 `PanelRegistry` 註冊，與其他面板堆疊繪製），顯示各來源狀態摘要與「Open Dev Tools ⌘⇧K」。整頁視圖是覆蓋整個工作區的浮層，以 ⌘⇧K（`devtools.open`，`Global`）開關，Esc 關閉。⌘⇧K 原本沒有綁定（⌘K 是清除終端機），沒有衝突。四個區段：Kubernetes、Local services、Resources、Logs & traces。
- **選擇加入**：`<config_dir>/devtools.json`（`WELLS_CONFIG_DIR`，預設 `~/.config/wells`，`version: 1`）記錄 `kubernetes`、`docker` 兩個開關，預設都關。沒開之前 Wells 不會執行 `kubectl` 或 `docker`，頁面只顯示首次使用卡片，說明會跑哪些指令。開啟方式：卡片上的「Enable read-only …」、Settings › Workspace 的「Dev tools」開關、`devtools.enable_source`。本機的 `lsof`、`ps`、`sysctl`、`vm_stat`、`df` 不連線也不改變任何東西，所以在 Local services、Resources 區段或停駐面板顯示時直接執行。檔案以原子寫入；損毀或版本較新時改名為 `.corrupt` 並提示。
- **argv 白名單**（`wells_app::devtools::policy::check_argv`，純函式，每次執行前都檢查）：
  - `kubectl`：`config get-contexts --output=name`、`config current-context`、`get namespaces|pods|deployments|services|events --output=json`、`get secrets --output=name`（只有名稱）、`describe pod|deployment|service <name>`、`logs <pod> [--tail=1..5000] [--container=]`。旗標只允許 `--context=`、`--namespace=`、`--request-timeout=1..120s`、`--output=`、`--tail=`、`--container=`，且必須寫成 `--name=value`、不得重複。其他動詞（`apply`、`delete`、`exec`、`port-forward`、`edit`、`scale`、`rollout`、`config use-context|view|set-context`）、短旗標、`-f`／`--follow`、`--kubeconfig`、`--as`、`--token`、`--server`、`describe secret`、`get secrets --output=json` 一律拒絕。名稱必須是 RFC 1123 小寫字元，不能以 `-` 開頭。
  - `docker`：`ps --format={{json .}}`、`logs --tail=N <id>`、`inspect <id>`。
  - `lsof -nP -iTCP -sTCP:LISTEN`、`ps -axo pid=,ppid=,pcpu=,rss=,comm=`、`sysctl -n hw.ncpu hw.memsize`、`vm_stat`、`df -k /`：完全相同才允許。
  - 選取 context 只會在每次呼叫加上 `--context=`，從不改 kubeconfig。
- **執行**：`devtools::runner::run_tool` 先檢查白名單，再從登入 `PATH` 找執行檔（與 `launch::find_executable` 相同），以 F56 的 `run_cancellable_capped` 在獨立程序群組執行：stdin 為 `/dev/null`（不會出現互動提示）、10 秒期限、`kubectl` 另帶 `--request-timeout=8s`、stdout 上限 8 MiB、逾時或取消時對整個程序群組送 SIGTERM，再升級 SIGKILL。明確設定 `PATH`、`HOME`、`KUBECONFIG`、`LC_ALL=C`、`NO_COLOR=1`。每個載入都是 GPUI 背景工作，各有取消權杖與世代編號；同類的新工作會取消舊的，過期結果直接丟棄。頁首的 Cancel 與 `devtools.cancel` 會取消所有進行中的工作。
- **灰色狀態**：`SourceStatus` 為 `off`、`not_installed`、`no_config`（找不到 kubeconfig 時不執行 `kubectl`）、`forbidden`（RBAC、Unauthorized）、`unreachable`（連不上、逾時）、`cancelled`、`failed`，每個都有一行說明。只有某個資源被 RBAC 拒絕時只灰掉那一段；第一個呼叫就連不上時整個載入停止，不會依序等完六個逾時。
- **遮蔽**：所有顯示的文字都經過 F59 的 `redact_secrets`（金鑰、JWT、Bearer、私鑰、`password=`／`token:` 之類鍵值），再加上：`kubectl describe` 的 `Environment:` 區塊裡每個值換成 `[REDACTED]`（`<set to the key …>` 與 `(v1:…)` 參照保留）；`docker inspect` 的 `Config.Env` 每個值遮蔽；事件訊息與每行日誌截到 1000 字元後遮蔽。Secret 永遠只列名稱。整頁視圖是 `wells desktop screenshot --redact` 的 `devtools` 遮蔽區域。
- **Kubernetes**：contexts（目前的標 ★）、namespaces（無法列出時只顯示目前的）、pods（READY、STATUS 依 kubectl 規則：Terminating、容器等待原因如 CrashLoopBackOff、Evicted、phase）、RESTARTS、AGE、deployments、services（含 NodePort）、Secret 名稱、最近 50 筆事件（新到舊，Warning 標色）。Pod 可 Describe 與 Logs（最後 300 行）；Follow 每 3 秒重新讀取尾端（不使用 `kubectl logs -f`）。
- **Local services**：`lsof` 的 LISTEN 連接埠，依（pid, port）合併位址。只綁在 `*`、`127.0.0.1`、`[::1]` 的連接埠可按 Open，用 `open http://localhost:<port>` 開瀏覽器。Docker 開啟後列出容器，可看 Logs 與 Inspect。Wells 不會停止或刪除任何程序與容器。
- **Resources**：CPU（所有程序 `%cpu` 總和除以核心數）、記憶體（`vm_stat` 的 active＋wired＋compressed）、`/` 的磁碟用量，以及每個執行中 Wells session 以 daemon 記錄的 pid 為根的程序樹（最多 100 個節點、8 層），在顯示時每 5 秒更新。
- **Logs & traces**：`WELLS_LOG_DIR` 內的檔案（daemon、app 日誌），每次最多讀尾端 512 KiB、400 行，可篩選。使用者的「log entries」存在 `devtools.json`：檔案（絕對路徑，以同樣方式唯讀讀取尾端）與連結（`https://`，`http://` 只允許 localhost，不得含帳密），連結只用 `open` 交給瀏覽器，Wells 自己從不抓取。以 `devtools.add_entry`／`devtools.remove_entry` 或直接編輯檔案管理。
- **動作**：`devtools.open`（⌘⇧K，可選 `section`）、`devtools.refresh`、`devtools.enable_source`、`devtools.select`（`context`、`namespace`）、`devtools.logs`（`source`=wells|file|pod|container）、`devtools.describe`（pod、deployment、service、container）、`devtools.cancel`、`devtools.open_link`（`name` 或 `port`）、`devtools.add_entry`、`devtools.remove_entry`。`wells desktop state` 新增 `devtools` 欄位，例如 `open:kubernetes kubernetes=ready docker=off ports=ready context=dev namespace=default`。

## Consequences

- **Positive**：常用的唯讀檢查（pods、日誌、事件、連接埠、容器、資源、追蹤連結）在 agent 旁邊一頁看完；agent 也能透過動作讀取同樣的資料，但無法改變叢集或程序。
- **Trade-offs / Risks**：依賴使用者安裝的 `kubectl`／`docker` 與其認證外掛；外掛如果需要瀏覽器登入，會在 8～10 秒後顯示 unreachable。Follow 是輪詢尾端，不是串流，快速輸出時兩次讀取之間的行可能被尾端截掉。遮蔽是樣式比對，無法保證抓到所有秘密。沒有 CRD、StatefulSet、Job、多叢集同時檢視或 metrics-server 的 CPU／記憶體。
- **Verification**：`devtools::tests`（19）涵蓋白名單（Wells 組出的每個 argv 都通過、所有變更型指令與逃逸旗標都拒絕）、未安裝與被拒絕時不啟動程序、kubeconfig 查找、灰色狀態分類、pods／deployments／services／events／secret 名稱解析、describe／inspect／日誌遮蔽、`lsof`／`docker ps`／`ps`／`vm_stat`／`df` 解析與程序樹上限、日誌尾端與篩選、設定檔預設關閉、驗證與 `.corrupt`。`ui::devtools_tests`（4）以 GPUI headless 與假 CLI 驗證 ⌘⇧K、啟用前不執行 `kubectl`／`docker`、RBAC、斷線、取消、過期結果、缺 kubeconfig／kubectl、逾時、遮蔽、Follow 與篩選、停駐面板、連接埠與連結開啟、日誌項目。`crates/wells-app/tests/devtools_sandbox.rs`（6）以 `TestSandbox` 與假 `kubectl`／`docker`／`lsof` 驗證收到的每個 argv 都在白名單內、`KUBECONFIG` 與 `HOME` 指向 fixture、逾時與取消會殺掉整個程序群組，並以真實 daemon 的 session pid 建立程序樹。
