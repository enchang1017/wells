# ADR-0040: Git 視圖改為以 commit graph 為主的單一畫面、衝突處理與右鍵操作（F67）

- **Status**: Accepted
- **Date**: 2026-12-20
- **Related Features**: `F67`（取代 `F66`／ADR-0039 的分頁版面；沿用 ADR-0039 的 `GitOp`、受限執行器、確認規則與期限，ADR-0037 的唯讀載入，ADR-0038 的「寫入先預覽、經點擊確認」，ADR-0016 的原生 Metal 截圖）

## Context
F66 的整頁 Git 視圖分成 Changes／Branches／History／Stashes 四個分頁，graph 以文字字元繪製且最多 8 條 lane，超過以 `…` 摺疊；merge、rebase、cherry-pick、revert 與解衝突都不支援。使用者回饋「有點不好用」，要求參考 GitKraken 或 VS Code Git Graph 的互動方式：以 commit graph 為主的單一畫面。限制：

1. ADR-0039 的安全規則不變：不自動碰遠端；遠端寫入與破壞性本機操作需要 App 內確認；`wells desktop run` 只會打開確認；絕不 force push；`GIT_TERMINAL_PROMPT=0`、期限、可取消、一次只跑一個操作；背景重新整理只讀取。
2. 一萬筆以上 commit 要順暢；lane 數不設上限。
3. 純邏輯（lane 配置、ref 解析、衝突狀態、選單對應的 argv、確認分類、相對時間、搜尋、並排差異）不得依賴 GPUI。
4. 前一版從未在真實視窗看過；這次必須以原生 Metal 截圖檢查。

## Options Considered
1. **保留分頁，只把 History 換成新 graph**：改動小，但仍要在分頁間切換才能暫存、看 commit 或處理分支，不符合要求。
2. **嵌入既有的 graph 元件或 webview**：GPUI 沒有現成元件；webview 要另一套樣式與 IPC，與 Wells 主題和快捷鍵整合差。
3. **以 GPUI 重寫單一畫面：左側 ref 側欄、中間虛擬化 graph、右側依選取變化的詳情；graph 以 `canvas` 路徑繪製；新操作沿用 `GitOp` 的固定 argv**：無新依賴，純邏輯可窮舉測試。

## Decision
採用選項 3。

1. **純模組（`wells-app::review`，無 GPUI）**：
   - `graph`：`layout_graph(nodes, wip)` 依 topo 順序逐列配置 lane。每條 lane 記住期望的 parent、顏色與是否虛線；commit 佔用第一條期望它的 lane（其他期望它的 lane 在上半列匯入），否則取第一個空位。第一個 parent 延續同一條 lane 與顏色；其餘 parent 若已有 lane 期望就畫一條匯入線，否則開新 lane（新顏色）。每列輸出上半（列頂 → 節點）與下半（節點 → 列底）的線段；相鄰兩列在 lane 位置上首尾相接。空位重複使用、尾端空 lane 移除，沒有上限。顏色由計數器決定，相同歷史得到相同顏色。WIP 列是虛擬節點，parent 為 HEAD，往 HEAD 的 lane 為虛線。
   - `refs`：`%D` 搭配 `--decorate=full` 解析成 pill（目前分支、其他本機、遠端、tag；略過 `origin/HEAD` 與 `refs/stash`）；`for-each-ref refs/tags` 取 tag 與 peeled commit；`split_remote_ref` 以已知 remote 名稱拆 `origin/feat`；`parse_track` 解析 ahead/behind。
   - `log`：`LogScope::All` 為 `--branches --remotes --tags HEAD`（不用 `--all`，避免 stash commit 進入 graph），`Current` 為 `HEAD`；每頁 1000 筆、上限 50,000，Load more 以更大上限重新讀取。
   - `conflict`：讀 `git rev-parse --absolute-git-dir`，依 `rebase-merge`／`rebase-apply`（排除 `applying`，那是 `git am`）、`MERGE_HEAD`、`CHERRY_PICK_HEAD`、`REVERT_HEAD` 判斷進行中的操作；Continue／Abort／Skip（merge 沒有 Skip）為 `<cmd> --continue|--abort|--skip`。
   - `history_op`／`history_ops`：`GitOp::History(HistoryOp)` 新增 checkout（detached）、建立／刪除／推送 tag、cherry-pick 與 revert（merge commit 加 `-m 1`）、reset soft/mixed/hard、Undo（`reset --soft HEAD~1`）、merge（`--no-edit`）、rebase、rename、刪除遠端分支（`push <remote> --delete refs/heads/<b>`）、`pull --rebase`、`fetch --all`、sequencer 指令、Use ours/theirs（`checkout --ours|--theirs -- <path>` 後 `add`）、標記已解決（`add`）。`needs_confirm`：detached checkout、刪除／推送 tag、所有 reset、Undo、rebase、刪除遠端分支、Use ours/theirs、Abort／Skip；`writes_remote`：推送 tag、刪除遠端分支；`needs_second_confirm`：reset `--hard`。會建立 commit 的操作（cherry-pick、revert、merge、rebase、continue）使用 commit 期限（可能跑 hooks）。
   - `menu`：`menu_items(target)` 依 commit／分支／stash／tag 產生右鍵選單；`menu_op` 把會執行 git 的項目對應到 `GitOp`，其餘（複製、比較、顯示、表單）由 App 處理。
   - `detail`：`git show -s --date=format-local:...` 取作者、本地時間、parents、完整訊息；`--name-status -z` 與 `--numstat -z` 合併成每檔 +/-；`load_compare_files` 為 `diff HEAD...<branch>`。
   - `split_diff`：hunk 標頭取行號；unified 列與並排列（刪除與新增配對，其餘兩側相同）。
   - `search`：`relative_time`；訊息、作者（不分大小寫）與 sha 前綴搜尋；上一個／下一個可循環。
   - `remote_ops`：`PushPreview` 新增 `source`，可推任一本機分支（`refs/heads/<b>:refs/heads/<b>`，沒有上游時 `--set-upstream`）。
   - 寫入用 git 子程序的 `GIT_EDITOR`／`GIT_SEQUENCE_EDITOR` 改為 `:`（git 內建的不開編輯器），不再依賴 PATH 上的 `true`，`merge --continue` 在受限 PATH 下也能完成。
2. **App（`ui/git_view/`）**：
   - 單一畫面：標題列（repo、分支 ↑↓、執行中轉圈、Undo、Pull ▾〔ff-only／rebase／fetch all〕、Push ↑N、Fetch、Branch、Stash、Pop、Open/Create PR 與 F56 PR 狀態 pill、右上 Git／Jira 圖示、Back to Terminal）、執行中與結果列、衝突橫幅（Continue／Abort／Skip），下方三欄以可拖曳分隔線調整寬度。
   - 左側：過濾框；LOCAL（HEAD 標記、↑↓）、REMOTE（依 remote 分組）、TAGS、STASHES、WORKTREES 可摺疊；點擊選取並捲動到對應 commit，雙擊分支 checkout，右鍵開選單。
   - 中間：`uniform_list` 虛擬化，只繪製可見列；欄位為 graph、pill＋訊息、作者、相對時間、短 sha，欄寬可拖曳；graph 每列一個 `canvas`，直線與三次 Bézier 曲線、實心 commit、空心 merge、HEAD 外環、虛線 WIP；All branches／Current branch 切換；⌘F 或 `/` 搜尋（高亮、上一個／下一個）；↑/↓ 移動選取、↩ 開啟第一個檔案差異、Esc 依序關閉選單、對話框、差異、搜尋、選取。首次載入自動選取 WIP（有變更時）或 HEAD。
   - 右側：WIP 為 Unstaged／Staged（逐檔 stage／unstage／discard、Stage all）、衝突檔案（Ours／Theirs／Resolved／Editor）與 summary＋description、Amend、Commit（⌘↩）；commit 為作者、日期、完整 sha（Copy）、可點的 parents、完整訊息、檔案與 +/-；另有分支比較與 stash 檔案。
   - 點檔案後差異取代中間的 graph：返回按鈕、Esc 回到 graph、WIP 檔案可逐 hunk stage／unstage、unified 與並排切換（也以 `uniform_list` 繪製）。
   - 右鍵選單、Pull 選單、名稱輸入（建立分支、tag、改名）與確認對話框都是 App 內的覆蓋層；hard reset 第一次點擊只會「上膛」，第二次才執行。
3. **動作（`keymap/git_actions.rs`）**新增 21 個：`git.select_commit`、`git.checkout_commit`、`git.create_tag`、`git.delete_tag`、`git.push_tag`、`git.cherry_pick`、`git.revert`、`git.reset`、`git.undo_commit`、`git.merge`、`git.rebase`、`git.rename_branch`、`git.delete_remote_branch`、`git.pull_rebase`、`git.fetch_all`、`git.continue`、`git.abort`、`git.skip`、`git.resolve`、`git.log_scope`、`git.search`；需確認者只打開對話框。
4. **原生截圖**：`wells-git-visual`（`gui-visual` feature，`scripts/gui-visual.sh git`）在 `/tmp/w-gv-*` 以沙盒 git 設定建立示範倉庫與衝突倉庫，開 1440×900 Metal 視窗（不啟動 daemon），存 9 張 PNG。
5. **除錯選擇器**：`git-view`、`git-row-<i>`、`git-pill-<row>-<i>`、`git-graph`、`git-sidebar`、`git-filter`、`git-sec-*`、`git-side-{local,remote,tag,stash,wt}-<i>`、`git-detail`、`git-detail-subject`、`git-file-<i>`、`git-parent-<i>`、`git-copy-sha`、`git-summary`、`git-description`、`git-amend`、`git-commit`、`git-change-<i>`、`git-staged-<i>`、`git-stage-<i>`、`git-unstage-<i>`、`git-discard-<i>`、`git-stage-all`、`git-unstage-all`、`git-discard-all`、`git-conflict-<i>`、`git-ours-<i>`、`git-theirs-<i>`、`git-resolved-<i>`、`git-editor-<i>`、`git-diff-back`、`git-diff-unified`、`git-diff-split`、`git-hunk-<i>`、`git-wb-diff`、`git-menu`、`git-menu-<i>`、`git-pull-ff`、`git-pull-rebase`、`git-fetch-all`、`git-prompt`、`git-prompt-ok`、`git-prompt-cancel`、`git-pending`、`git-confirm`、`git-pending-cancel`、`git-conflict-banner`、`git-seq-{continue,abort,skip}`、`git-split-{sidebar,detail}`、`git-col-{graph,author,date,sha}`、`git-scope-{all,current}`、`git-search*`、`git-log-more`、`git-undo`、`git-pull`、`git-push`、`git-fetch`、`git-branch`、`git-stash`、`git-pop`、`git-create-pr`、`git-pr-pill`，以及 ADR-0039 的 `git-report*`、`git-running`、`git-cancel`、`git-push-command`、`git-pr-*`、`top-git*`、`top-jira`。

## Consequences
- **Positive**：看歷史、暫存、提交、分支與衝突處理都在同一畫面；graph 不再有 lane 上限，大型歷史只繪製可見列；新操作全部是固定 argv、可窮舉測試；安全規則與 ADR-0039 一致；有真實視窗截圖可審查。
- **Trade-offs / Risks**：
  - Load more 以更大上限重新讀取，而非接續；背景重新整理在 refs、HEAD 與 dirty 狀態沒變時重用上次的 graph。
  - lane 不壓縮：中途結束的 lane 留下空位，直到有新分支使用。
  - 衝突時 WIP 列不畫 `MERGE_HEAD` 的第二條線；rebase 期間 ours／theirs 的意義相反，介面只在確認文字中說明。
  - 不支援互動式 rebase、squash、submodule、LFS 與 force push。
  - 工作區外觀只有 Midnight 與 Black Gold（深色）；沒有淺色 Git 視圖。
- **Verification**：
  - Unit：`review::graph_tests`（線性、merge、octopus、交叉匯入、40 條 lane、兩萬筆效能與 lane 重用、WIP 虛線、ref pill、tag 與 remote 拆解、進行中狀態、相對時間、搜尋、並排差異、numstat）、`review::history_tests`（選單 → argv、確認與第二次確認分類、無 force、期限）、`workbench_tests` 更新。
  - GPUI headless：`ui/git_view/tests.rs`（沿用 F66 流程於新畫面）與 `graph_view_tests.rs`（鍵盤、右鍵選單與 hard reset 兩次確認、WIP 提交與 Undo、分隔線與欄寬、一萬筆虛擬化時間預算、遠端與破壞性動作只開確認、merge 衝突橫幅與 Use ours＋Continue、側欄過濾／選取／雙擊 checkout／scope）。
  - TestSandbox 整合：`wells-cli/tests/git_graph_cli.rs`（merge 衝突 → 取一側 → continue、rebase 衝突 → abort、cherry-pick 與 skip、revert（含 merge）、reset 三種與 Undo、tag 建立／推送到本機 bare／刪除、分支推送與改名與刪除遠端分支、`--branches --remotes --tags` 分頁與 decorations、commit 詳情與分支比較）。只用沙盒 git 設定與本機 bare 倉庫，不連網、不呼叫真實 `gh`／`glab`／agent CLI。
  - 原生：`scripts/gui-visual.sh git` 的 9 張 PNG 經人工檢視。

## Amendment (2026-12-21): Graph | Changes 模式、統一資料夾規則、非 git 資料夾狀態

### Context
使用者回饋：「現在 git 頁面是只有變動才會出現，我想要 git graph 跟 git change 兩種」。截圖中 Space 資料夾是家目錄（不是 repo），整頁只顯示 git 的原始錯誤 `fatal: not a git repository…`，底部還殘留「Showing Git Changes」。另外各 Git 介面選資料夾的方式不一致：整頁看 Team，Git 面板與 ⌘⇧E 看焦點 session 的 cwd。

### Decision
1. **兩個明確模式**：標題列加入 `Graph | Changes` 分段控制（樣式同 Team 標頭的 Dashboard | Workflow）。
   - Graph：原本的 graph 畫面；WIP 列多一個「Open in Changes →」。
   - Changes：全寬工作區檢視。左側 Unstaged／Staged 清單（逐檔 stage／unstage／discard〔沿用確認〕、Stage all、Unstage all、Discard all），下方固定提交框（summary、description、Amend、Commit ⌘↩）；右側為選取檔案的差異（逐 hunk stage／unstage、unified／並排、× Close），未選取時提示選檔或「Nothing to commit」。左右以可拖曳分隔線（`git-split-changes`）調整。Changes 模式下只處理 Esc，↑/↓／↩／⌘F／`/` 不作用；檔案離開所屬清單（例如提交後）時差異自動關閉。
   - 重用 `render_wip` 的清單與提交框、`render_diff` 的差異窗格，不複製邏輯。模式與欄寬一樣存在 `GitWorkbench`，關閉再開仍保留（App 重啟後回到 Graph）。
   - 新動作 `git.show_graph`、`git.show_changes`（命令面板「Git View: Graph」／「Git View: Changes」），沒有預設快捷鍵。
   - Graph／Changes／空狀態的內容由 `render_git_content`（橫幅＋本體＋分隔線拖曳）產生，與整頁外框（標題列、覆蓋層）分開，之後可放進 ⌘P 浮動視窗或分頁。
2. **單一資料夾規則**（`git_folder_target`，Git 整頁、Git 面板、⌘⇧E 共用）：情境中的 Team（Git 頁的 Team，或焦點 session 所屬 Team）優先，焦點成員有 worktree 時用 worktree，否則用 Team 資料夾；沒有 Team 時用目前 Space 的資料夾。不使用 session 啟動時的 cwd，也不追蹤 shell 的即時 cwd。遠端 Space 維持原本的錯誤訊息。Git 面板的來源列改為 `Team <name>: ~/path`、`Team <name> worktree: ~/path` 或 `Space folder (<space>): ~/path`。
3. **非 git 資料夾狀態**：`repo_root` 的錯誤經 `review::is_not_a_repo_error`（git 以 `LC_ALL=C` 執行，訊息固定）判定後，不再顯示原始 stderr，而是顯示「This folder isn't a git repository」、選出資料夾的規則與路徑，以及：
   - Space 規則時的「Set Space folder…」：以資料夾選擇器選擇後寫入目前 Space 的 `default_cwd` 並儲存版面（目前 App 沒有其他修改 Space 資料夾的介面）。
   - 「Choose folder…」：只暫時改變 Git 頁顯示的資料夾；原本的規則目標改變（切換 Space、Team 或焦點）時自動失效。
   - 其他本機 Space 資料夾若是 repo，列出「Open <Space> · <path>」（同樣是暫時檢視）。只在非 repo 時於背景以 `git rev-parse` 檢查。
   - 不提供 `git init`：家目錄初始化容易出錯，且需要在 repo 根目錄之外執行的新操作。
   - 此狀態下標題列需要 repo 的按鈕（Undo、Pull、Push、Fetch、Branch、Stash、Pop、Create PR）變淡且不作用。
4. **暫時性提示**：`panel.focus` 的「Showing <panel>」、成功的操作結果、複製、開啟編輯器／網址、搜尋無結果、Push／PR 準備提示改用 `flash_banner`（4 秒後消失）；「… needs a Confirm click」在確認框關閉（取消、Esc、確認、換資料夾）時清除。錯誤維持常駐。

### Consequences
- 看歷史與整理工作區各有專用版面；所有 Git 介面對「哪個資料夾」答案一致，且可從空狀態直接把 Space 指到 repo。
- 在單一 Space 中切換到不在 Team 的 shell 不再改變 Git 介面的資料夾；需要看其他資料夾時改 Space 資料夾或用 Choose folder…。
- **Verification**：Unit `review::workbench_tests::not_a_repo_errors_are_told_apart_from_other_git_failures`；GPUI headless `ui/git_view/modes_tests.rs`（模式切換與保留、Changes 模式 stage／unstage／hunk／discard 確認／commit、非 repo 狀態與按鈕停用、Space repo 按鈕、面板橫幅淡出、確認提示隨對話框清除）與 `ui/git_view/target_tests.rs`（Space 資料夾優先於焦點 session、Team 資料夾與 worktree、空狀態規則與 Set Space folder、Git 面板與 ⌘⇧E 同一規則）；原生截圖新增 `11-changes-mode.png`、`12-not-a-repo.png`。
