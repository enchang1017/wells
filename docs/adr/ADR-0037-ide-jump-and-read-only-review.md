# ADR-0037: IDE 跳轉、側欄分支追蹤與唯讀的變更審查（F56）

- **Status**: Accepted
- **Date**: 2026-12-20
- **Related Features**: `F56`（建立在 `F41`／ADR-0031 桌面控制端點、`F49`／ADR-0036 內建 Git 面板、`F27`／ADR-0029 Space 綁定資料夾之上；為 `F58` 工作單流程的基礎）

## Context
Herdr 的日常流程是：按 ⌘⇧E 把目前專案丟進編輯器、看這次改了什麼、確認分支有沒有推上去、PR 的 CI 是否通過。F49 的 Git 面板只列出變更檔案（點擊複製路徑），沒有差異內容、沒有上游追蹤，也看不到合併請求。需求與限制：

1. ⌘⇧E 開啟目前工作目錄（焦點 session 的 worktree／cwd，否則 Space 資料夾），並顯示專案與單一 session 的變更。
2. 支援工作樹、分支、差異與 PR/MR 檢視；沒有權限或 CLI 未登入時要清楚說明；絕不自動推送。
3. Wells 不保存任何權杖（安全模型）；遠端 Forge 只能透過使用者已安裝並已登入的 `gh`／`glab`。
4. ADR-0036：UI 執行緒不做阻塞 I/O；外部程序都要有期限與輸出上限。ADR-0033：遠端 Space 的路徑不在本機。
5. 測試不得呼叫真實 `gh`／`glab`、網路或使用者的 git 設定。

## Options Considered
1. **直接呼叫 GitHub／GitLab REST API**：需要 Wells 自己保存權杖、處理 OAuth 與自架 GitLab 主機，違反「不保存權杖」，且要新增 HTTP 依賴。
2. **內嵌 libgit2 計算差異與上游**：新增大型原生依賴，與 F49 已採用的 `git` CLI 行為（設定、hooks、worktree）可能不一致。
3. **沿用 `git` CLI，Forge 透過使用者登入 PATH 上的 `gh`／`glab` 唯讀查詢，編輯器以 PATH 偵測**：無新依賴、認證完全交給官方 CLI；缺少 CLI 或未登入時降級為說明文字。

## Decision
採用選項 3。

1. **純模組 `wells-app::review`（無 GPUI 依賴）**：
   - `run`：`run_bounded(Command, timeout, max_bytes)` 共用 F49 的讀取執行緒與期限等待（`panels::git_changes` 的輔助函式改為 `pub(crate)`）。`ReviewOptions { git, search_path, env, git_timeout=5s, forge_timeout=10s }`；`search_path` 為 App 的登入 shell `PATH`（`AppBackend::login_path`，與 launcher 偵測 agent CLI 相同），只用來尋找 `gh`／`glab`／編輯器／`open` 並作為其子程序的 `PATH`；`git` 子程序固定 `GIT_OPTIONAL_LOCKS=0`、`GIT_TERMINAL_PROMPT=0`、`LC_ALL=C`，並移除繼承來的 `GIT_DIR`、`GIT_INDEX_FILE`、`GIT_WORK_TREE` 等倉庫定位變數，只以 `-C <dir>` 尋找倉庫。`GitLoadOptions` 新增 `env`，讓測試能隔離 git 設定。
   - `branch`：`git status --porcelain=v2 --branch --untracked-files=no`（256 KiB 上限）解析 `branch.head`／`branch.upstream`／`branch.ab`／`branch.oid (initial)`；`label()` 為 `main ↑2 ↓1`（0 不顯示、分離 HEAD 為 `detached`），`tracking()` 為「2 ahead, 1 behind origin/main」／「no upstream (not pushed)」。
   - `worktrees`：`git worktree list --porcelain`，最多 50 筆，含分離、bare、locked、prunable。
   - `diff`：單一檔案的 unified diff。已追蹤檔案 `git diff --no-color --no-ext-diff --find-renames HEAD -- [orig] path`；未追蹤檔案或尚無 commit 的倉庫 `git diff --no-index -- /dev/null path`（結束碼 1 視為成功）。上限：輸出 1 MiB、顯示 800 行、每行 400 字（tab 轉四個空白）；新增／刪除行數涵蓋隱藏部分；以 hunk 狀態分類行，hunk 內以 `---` 開頭的刪除行不會被當成檔頭；`Binary files … differ` 標示為二進位。
   - `forge`／`forge_state`：遠端 URL 取分支上游的 remote，否則 `origin`。主機為 `github.com`（含子網域）→ `gh pr view --json number,title,state,url,isDraft,statusCheckRollup`；主機含 `gitlab` → `glab mr view --output json`；其他主機 → `Unsupported(host)`，沒有 remote → `NoRemote`，分離 HEAD → `NoBranch`，CLI 不在 PATH → `CliMissing`。失敗時依 stderr 分類：找不到 PR/MR → `NoPullRequest`；`auth login`、`401`、`unauthorized`、`not logged` 等 → `NotAuthenticated`（提示執行 `gh auth login`／`glab auth login`）；`403`、`forbidden`、`permission`、`could not resolve to a repository` → `NoPermission`；逾時 → `TimedOut`。子程序環境加上 `GH_PROMPT_DISABLED=1`、`GH_NO_UPDATE_NOTIFIER=1`、`GLAB_CHECK_UPDATE=false`、`NO_PROMPT=1`、`NO_COLOR=1`，stdin 為 null，不會互動詢問。CI：`gh` 的 CheckRun（未完成為 pending、完成看 conclusion）與 StatusContext 合計；`glab` 取 `head_pipeline`（否則 `pipeline`）狀態；摘要如 `PR #12 open · CI failing (1 of 2)`、`MR !3 draft · CI running (1 pending)`。
   - `editor`：依序尋找 `code`（VS Code）、`cursor`、`zed`，都沒有時用 `open`（資料夾直接開、檔案用 `open -R` 在 Finder 中顯示）；`open` 也不在 PATH 時回報「no editor found」，不使用寫死的系統路徑。開啟 PR 只接受沒有空白與控制字元的 `https://` URL，交給 `open`。啟動後由輔助執行緒回收子程序。
2. **唯讀紀律**：Wells 只執行 `status`、`worktree list`、`diff`、`remote get-url`、`pr view`、`mr view`、`open`；不執行 `push`、`fetch`、`pr create`、`mr create`、`merge`，也不讀寫任何權杖。ahead/behind 依據本機已有的遠端追蹤參考，不主動 `fetch`。
3. **App（`ui/review_ui.rs`、`ui/review_panel.rs`）**：
   - Git 面板可見時，`tick_panels` 另外排程倉庫載入（目標資料夾改變、手動或每 30 秒）：先在背景執行緒載入分支與工作樹並套用，再載入 Forge 狀態，以 generation 丟棄過時結果。面板顯示：變更來源（`Session <name> · ~/path` 或 `Space folder · ~/path`）與「Open ⌘⇧E」、分支追蹤、PR/MR 列（有 PR 時可點擊在瀏覽器開啟，依 CI 狀態上色；其他狀態為灰色說明）、兩個以上工作樹時列出工作樹（目前所在者以 ● 標示）。
   - 點擊變更檔案改為選取並在背景載入差異（取代 ADR-0036 的「點擊複製路徑」）；差異標題列有 `+N −M`、Open（在編輯器開啟檔案）、Copy path、×。git status 重新載入後，若選取的檔案已不在清單或目錄改變，差異自動關閉。
   - 側欄：Teams 面板可見時，對目前 Space 中有 `cwd` 的 Team（最多 24 個資料夾）在背景載入分支狀態，每個資料夾 15 秒內不重複；Team 名稱旁顯示 `main ↑2 ↓1`（有 ahead/behind 時為琥珀色），tooltip 為追蹤說明。非 git 資料夾不顯示。
   - 遠端 Space：不執行任何本機 git，⌘⇧E 回報「<alias> is a remote Space」。
4. **動作（`ActionRegistry`，Workspace 情境）**：`git.open_in_editor`（預設 ⌘⇧E，可選 `path`：絕對路徑；不帶參數時同時 `panel.focus git` 並強制重新整理）、`git.show_diff`（顯示 Git 面板，可選 `file` 為清單中的相對路徑，否則 `ActionFailed`）、`git.open_pr`（沒有 PR 時以狀態說明回 `-32026 ActionFailed`）。`wells desktop state` 新增 `git_branch` 與 `review`（文字輸出 `branch     main ↑2 ↓1`、`review     PR #12 open · …`），只在 Git 面板載入過之後出現。
5. **除錯選擇器**：`git-source`、`git-open-editor`、`git-branch`、`git-pr`、`git-pr-note`、`git-worktrees`、`git-worktree-<i>`、`git-diff-header`、`git-diff-body`、`git-diff-note`、`git-diff-open`、`git-diff-copy`、`git-diff-close`、`team-branch-<team>`。

## Consequences
- **Positive**：不新增依賴、不保存權杖；GitHub、GitLab（含自架）只要官方 CLI 已登入即可使用；缺少 CLI、未登入、無權限、不支援的主機都有明確文字而不是錯誤；所有外部程序都有期限與輸出上限，不阻塞 UI。
- **Trade-offs / Risks**：
  - ahead/behind 只反映最後一次 `fetch` 的結果；Wells 不會代為 fetch。
  - PR/MR 狀態每 30 秒（面板可見時）查詢一次，會消耗 `gh`／`glab` 的 API 配額；`gh`／`glab` 的錯誤訊息若改版，分類可能落到通用的「failed」，但仍顯示原始第一行。
  - 差異只比較工作目錄與 `HEAD`（暫存與未暫存合併顯示），不提供逐 hunk 暫存或編輯；超過 800 行或 1 MiB 時提示在編輯器中開啟。
  - 側欄每次繪製都會計算目前 Space 的 Team 資料夾（與繪製側欄相同的成本），實際 git 呼叫受 15 秒節流。
  - 編輯器偏好順序固定為 code → cursor → zed，尚無設定項目。
- **Verification**：
  - Unit tests（`wells-app::review::tests`，14 項）：porcelain v2 標頭（ahead/behind、初始、分離、無上游、髒狀態、異常值）、工作樹清單（分離、bare、locked、prunable、上限）、unified diff 分類／計數／截斷／tab／二進位／hunk 內的 `---`、diff 參數（追蹤、重新命名、未追蹤、尚無 commit）、遠端主機解析（https、ssh、scp、帳密、埠號、本機路徑）與 GitHub／GitLab／不支援分類、`gh`／`glab` JSON 對應（open／draft／merged／closed、CheckRun／StatusContext、pipeline）、stderr 分類、所有灰色狀態的說明文字、以假 `git`／`gh` 驗證缺少 CLI／未登入／就緒／不支援主機／無 remote／分離 HEAD／逾時、編輯器優先順序與 Finder 後備、URL 驗證、受限執行器（找不到程式、逾時、輸出上限）。
  - GPUI headless（`ui/review_tests.rs`，4 項）：⌘⇧E 以假 `code` 開啟 Space 資料夾並顯示 Git 面板、檔案、分支與「No git remote」；點擊檔案顯示差異、`git.show_diff` 對 3000 行未追蹤檔案只顯示 800 行、未知檔案報錯、× 關閉；GitHub remote 下缺少 `gh`、未登入、就緒三種狀態與 `wells desktop state` 的 `review`，點擊 PR 列以假 `open` 開啟網址且 `gh` 參數不含 push／create／merge；側欄 Team 以真實上游（本機 bare 倉庫）顯示 `main ↑2 ↓1`。
  - `TestSandbox` 跨程序（`wells-cli/tests/review_cli.rs`，8 項）：真實 git 上游與分歧、分離 HEAD、非倉庫；連結工作樹；修改／刪除／重新命名／未追蹤／二進位差異；1 MiB 上限、尚無 commit、1 ms 期限；假 `gh` 的無 PR／403／draft＋CI 並確認在倉庫目錄執行且無寫入指令；假 `glab` 的 401 與 MR＋pipeline、Bitbucket 與無 remote；假編輯器與 `open` 的優先順序與 URL 驗證；透過真實 `wells desktop state`／`run git.open_pr` 與桌面控制伺服器取得分支、審查摘要並開啟 PR，路徑參數錯誤回 `InvalidActionParams`。所有測試使用沙盒 `GIT_CONFIG_GLOBAL`、`GIT_CONFIG_NOSYSTEM=1`，只在假 CLI 目錄中尋找 `gh`／`glab`／編輯器／`open`。

## Amendment (2026-12-21)
⌘⇧E 與 Git 面板的目標資料夾改用 ADR-0040 Amendment 的單一規則：情境中的 Team（焦點成員的 worktree，否則 Team 資料夾），否則 Space 資料夾；不再使用焦點 session 的 cwd。面板來源列改為 `Team <name>: ~/path` 或 `Space folder (<space>): ~/path`；開啟編輯器的成功訊息與「Showing Git Changes」改為 4 秒後淡出。
