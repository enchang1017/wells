# ADR-0038: Jira 工作單流程：分支連結、Keychain 權杖、確認後才寫入（F58）

- **Status**: Accepted
- **Date**: 2026-12-20
- **Related Features**: `F58`（建立在 `F36`／ADR-0020 工作範本與首次訊息、`F48`／ADR-0035 權限模型、`F56`／ADR-0037 分支追蹤與受限執行器之上）

## Context
Herdr 的團隊流程是：⌘⇧J 叫出指派給自己的工作單 → 看內容 → 開分支與 agent 開工 → 在工作單上指派、轉狀態、留言。Wells 已有分支追蹤（F56）與工作範本（F36），但沒有工作單來源。需求與限制：

1. ⌘⇧J 開啟工作單：搜尋、查看、選取後以工作範本啟動。
2. 指派、狀態變更、留言先預覽，經明確操作才送出；重試不得重複送出；權限拒絕要清楚顯示。Agent 不能在沒有人確認的情況下寫入 Jira。
3. 支援 Jira Cloud（`*.atlassian.net`，email + API token 的 Basic auth）與 Data Center（PAT 的 Bearer）。Wells 不得把權杖存成明文檔案。
4. 不新增 HTTP／TLS 依賴；UI 執行緒不做阻塞 I/O；外部程序都有期限與輸出上限（ADR-0036／0037）。
5. 測試不得連網、不得碰真實 Jira、Keychain、`acli`、使用者的設定或 git 設定。

## Options Considered
1. **加入 `reqwest`／`ureq` 直接呼叫 REST**：新增 TLS 與 async 依賴樹；Wells 其餘外部互動都經由 CLI。
2. **只用 Atlassian 官方 `acli`**：認證交給 `acli`，但未安裝或未登入的使用者無法使用；寫入指令與 JSON 格式仍在變動，Data Center 不支援。
3. **`curl` + Keychain，有登入的 `acli` 時優先用於讀取**：macOS 內建 `curl` 與 `security`，無新依賴；權杖只經由 stdin 傳給子程序；`acli` 可用時免設定即可讀取。

## Decision
採用選項 3。

1. **連結方式**：工作單與工作以分支名稱連結：從 F56 已讀取的分支（側欄 Team 的 `cwd`、Git 面板）找出第一個 `[A-Z][A-Z0-9]+-\d+`（前後不得緊鄰英數字），不另存對照表。Team 標題下方顯示 `KEY · 標題 · 狀態`（To Do 灰、In Progress 強調色、Done 綠），點擊在瀏覽器開啟；未設定或失敗時只顯示灰色的 key，tooltip 說明原因。每個 key 60 秒內不重複查詢，最多 24 個。
2. **`wells-core::jira`（無 GPUI，CLI 與 App 共用）**：
   - `config`：`<config_dir>/jira.json`（`WELLS_CONFIG_DIR`，否則 `~/.config/wells`），內容只有 `base_url`、`flavor`（`cloud`／`data_center`）、`email`；以 0600 原子寫入。URL 必須是 `https://`，只有 loopback（`127.0.0.1`／`localhost`）允許 `http://`；不得含帳密、query、空白或引號。`*.atlassian.net` 推定為 Cloud，Cloud 必須有 email。
   - `keychain`：權杖存在 macOS Keychain，service `wells.jira`、account `<email>@<host>`（DC 為 host）。寫入使用 `security -i` 並把指令從 stdin 傳入，權杖不出現在任何 argv；讀取 `find-generic-password -w`，44 視為不存在。可用 `WELLS_KEYCHAIN_COMMAND` 換成測試用假程式。權杖拒絕空白、引號、反斜線與控制字元。
   - `http`：`curl --disable --config -`，URL、方法、`Authorization`、JSON body 與 `max-time` 都寫在 stdin 的 curl 設定中（不讀 `.curlrc`、不出現在 argv）；`write-out` 加上狀態碼標記。分類：2xx（空 body 為 `None`）、401 未登入、403 無權限、404 不存在、curl 28 逾時、5/6/7/35/52/55/56/60 網路錯誤、其他失敗並附 Jira 的 `errorMessages`／`errors`。輸出上限 2 MiB，程序期限為 `timeout + 2s`。
   - `model`：Cloud 讀取走 `/rest/api/3`（搜尋 `/rest/api/3/search/jql`），DC 走 `/rest/api/2/search`；描述支援 v2 純文字與 v3 ADF（攤平成文字），上限 4000 字、標題 300 字。查詢：空白 → `assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC`；符合 key → `key = AB-1`；其他 → `text ~ "<跳脫後>"`，最多 50 筆。分支名稱 `<KEY>-<slug>`（slug 小寫英數、最多 40 字）。首次訊息包含 key、標題、網址、狀態與描述。
   - `client`：`JiraSession::connect` 讀取設定與 Keychain；搜尋路徑上有 `acli` 且 `acli jira auth status` 成功時，讀取（`workitem search --json`、`workitem view --json`）優先用 `acli`，失敗再退回 REST。寫入只走 REST（v2 的 `assignee`、`transitions`、`comment`），只有 `acli` 時為唯讀並提示 `wells jira login`。
   - `writes`：`WriteIntent`（指派給我、轉換、留言）有預覽文字與 `dedup_id`（類型、key、內容與「預覽 nonce」的 FNV-1a）。`execute_write` 以 `WriteLedger`（`<state_dir>/jira-writes.json`，最多 200 筆）記錄 Pending／Sent：同一個預覽已 Sent 直接回「已套用」；前次逾時或網路錯誤留下 Pending 時，先向 Jira 驗證（指派人是否為我、狀態是否已是目標、留言是否帶有相同 `wells.dedup` comment property 或相同內文），已套用就不再送出；確定失敗（401／403／404 等）則清除紀錄。留言送出時附 `properties: [{key: "wells.dedup", value: {id}}]`。
3. **App（`ui/issues_ui.rs`、`ui/issues_view.rs`、`wells-app::issues`）**：
   - ⌘⇧J（`issues.open`）開啟浮層：搜尋列（Enter 搜尋、↑↓ 選取、Esc 依序取消預覽／留言／關閉）、清單（key、標題、彩色狀態）、詳情（標題、狀態、指派人、描述）與按鈕 Start ▶、Open ↗、Assign to me…、Transition…、Comment…。所有 Jira 呼叫都在背景執行，以 generation 丟棄過時結果；狀態列顯示來源（REST／acli）。未設定、無權杖、401、403、逾時都以灰色說明呈現。
   - 寫入：按鈕只會產生預覽框（「nothing is sent until you confirm」），只有點擊 Confirm 才送出；預覽顯示時 Enter 不做任何事；送出中再次點擊只顯示「Already sending」。逾時保留預覽並提示可再按 Confirm（會先驗證）；權限拒絕顯示 Jira 的訊息並移除預覽。沒有任何桌面動作或 CLI 指令能寫入 Jira。
   - Start：`git check-ref-format` 驗證分支名；在 Space 資料夾的倉庫建立或重用 `<repo>/.worktrees/<KEY>-<slug>`（已有分支就掛上、已有工作樹就重用、尚無 commit 時報錯），並把 `/.worktrees/` 加入 `.git/info/exclude`；只執行本機 git，不 fetch、不 push。以 F36 的 `issue` 範本（Space 資料夾的 `.wells/templates`，再來個人範本）包住工作單文字，沒有範本時用啟動器的預設 agent；首次訊息一律以 `arg` 模式放在最後一個參數（`stdin` 範本也改為 `arg`）；預設 agent 為 shell 時不傳訊息。以 key 為名建立 Team（同一工作樹已有 Team 則加入），在新分頁啟動（沿用啟動器的 `LaunchIntoPane`）。遠端 Space 不支援。
   - 動作：`issues.open`（⌘⇧J，可選 `query`）、`issues.start`（必填 `key`）、`issues.open_in_browser`（可選 `key`，預設為焦點資料夾分支的 key）。`wells desktop state` 新增 `issue`（文字輸出 `issue      AB-1 · … · In Progress`）。原本 ⌘⇧J 的 `agent.next_attention` 改為 ⌘⌥J。
   - 除錯選擇器：`issues-search`、`issues-row-<i>`、`issues-state`、`issues-detail-*`、`issues-start`、`issues-open`、`issues-assign`、`issues-transitions`、`issues-transition-<i>`、`issues-comment`、`issues-comment-input`、`issues-preview`、`issues-confirm`、`issues-cancel`、`issues-notice`、`team-issue-<team>`。
4. **CLI**：`wells jira login --url <site> [--email <you>] [--flavor cloud|dc] [--no-verify]` 從 stdin 讀權杖（終端機時關閉回顯），先以 `/rest/api/2/myself` 驗證，成功才寫入 Keychain 與設定；`wells jira status [--json] [--offline]`（網站、權杖是否存在、`acli` 狀態、即時檢查；不可用時結束碼 1）；`wells jira logout`（刪除 Keychain 項目與設定）。

## Consequences
- **Positive**：無新依賴；權杖不落地、不進 argv；`acli` 已登入的使用者免設定即可瀏覽；所有寫入都需人在 App 中點擊確認，重試不會重複留言；工作單與工作以分支自然連結。
- **Trade-offs / Risks**：
  - 只支援 Jira；GitHub／GitLab issues 尚未支援。
  - `acli` 的 JSON 格式未正式文件化，解析失敗時退回 REST（若已登入）；`acli` 只用於讀取。
  - Jira Data Center 舊版若不接受 comment `properties`，留言會失敗並顯示 Jira 的錯誤；驗證另以相同內文比對作為後備，因此「刻意重複留言相同文字」在前次逾時後會被視為已送出。
  - `stdin` 模式的範本在 App 中改為 `arg`；不支援 `ready_pattern` 等候。
  - 側欄每 60 秒對每個 key 查詢一次，會消耗 Jira API 配額。
- **Verification**：`wells-core::jira::tests`（14）、`wells-app::issues::tests`（4）、GPUI headless `ui/issues_tests.rs`（5）、`TestSandbox` 的 `wells-cli/tests/jira_cli.rs`（5）。測試以 `FakeJira`（loopback `TcpListener`）、假 `security`（`write_fake_security`）、假 `acli` 與沙盒 git 設定執行；真實 `curl` 只連 `127.0.0.1`。
