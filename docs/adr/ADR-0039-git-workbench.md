# ADR-0039: 完整 Git 工作台：整頁視圖、可取消的寫入操作、遠端寫入只能在 App 內確認（F66）

- **Status**: Accepted（畫面版面由 [ADR-0040](./ADR-0040-git-graph-view.md) 取代：分頁改為 commit graph 單一畫面，graph lane 不再有 8 條上限，並支援 merge／rebase／cherry-pick／revert 與解衝突；`GIT_EDITOR` 改為 `:`）
- **Date**: 2026-12-20
- **Related Features**: `F66`（建立在 `F56`／ADR-0037 受限執行器、分支追蹤與差異之上；沿用 `F58`／ADR-0038「寫入先預覽、經點擊確認」的規則與分支 Jira key 偵測；`F41`／ADR-0031 桌面控制端點）

## Context
F56 的 Git 面板是唯讀的窄停駐區：看得到分支、變更、差異與 PR，但不能操作。使用者預期的是類似 VS Code Source Control 的完整 Git 面板，並明確要求：整頁 Git 視圖、Stage／Commit（含逐 hunk）、分支／Log／Stash、Push／Pull／Fetch 與建立 PR/MR，右上角 Git 與 Jira 圖示。限制：

1. 不可自動推送；推送與建立 PR/MR 必須先預覽並在 App 內點擊確認，`wells desktop run` 不能直接完成遠端寫入（與 F58 的 Jira 寫入相同）。永遠不 force-push。
2. pre-commit hook 可能跑好幾分鐘：提交要在 UI 執行緒以外執行、期限要寬、可取消，hook 的輸出要完整顯示。
3. 網路操作使用使用者自己的 git 憑證與登入 shell `PATH`，絕不在 App 內詢問密碼。
4. 純邏輯（parser、hunk patch、graph lane、預覽）不得依賴 GPUI；測試不得連網或呼叫真實 `gh`／`glab`／agent CLI。

## Options Considered
1. **libgit2 / gitoxide**：需要大型原生依賴，hooks、credential helper、`core.sshCommand` 等行為要自己重做，與 F49/F56 的 git CLI 結果可能不一致。
2. **在 Wells 內嵌終端機執行 git 指令**：互動式提示會出現在終端，但無法做 hunk 暫存、預覽與結構化錯誤說明。
3. **沿用 git CLI，所有寫入集中在固定 argv 的 `GitOp`，於背景執行緒以獨立 process group 執行**：無新依賴；hooks、憑證、設定完全沿用使用者環境；可在單元測試中窮舉每個操作的參數。

## Decision
採用選項 3。

1. **純模組（`wells-app::review`，無 GPUI）**：
   - `status`：`git status --porcelain=v2 -z --branch --untracked-files=all`（8 MiB、2000 筆）拆成 Staged／Changes／Conflicts（type 1/2/u/?；rename 的原路徑在下一個 NUL 欄位）；工作目錄一律先以 `git rev-parse --show-toplevel` 取得倉庫根目錄，路徑都相對於根目錄。
   - `hunks`：`git diff [--cached] --no-color --no-ext-diff --src-prefix=a/ --dst-prefix=b/ --no-relative -- <path>`（未追蹤檔 `--no-index /dev/null`；commit 為 `git show --format= --diff-merges=first-parent`），2 MiB、3000 行，只保留完整 hunk。單一 hunk 的 patch = 檔頭 + 該 hunk（保留 `\r` 與 `\ No newline`）；新增／刪除／rename／mode 變更／二進位／非 UTF-8／輸出被截斷時不提供逐 hunk 操作。
   - `commit`：訊息正規化（行尾空白、首尾空行），以 `git commit -F -` 經 stdin 傳入；amend 且訊息空白時 `--amend --no-edit`；沒有 staged 且非 amend 時拒絕。永遠不加 `--no-verify`。
   - `branches`：`for-each-ref`（U+001F 分隔、依 committerdate、最多 500 筆、略過 `origin/HEAD` 與 tag）；名稱先以 `check-ref-format` 的主要規則檢查；遠端分支沒有本機分支時 `git switch --track origin/x`；刪除為 `git branch -d`，只在失敗為「not fully merged」後由第二次確認改用 `-D`。
   - `log`：`git log --topo-order HEAD`，每頁 300 筆、上限 3000（Load more 重新讀取更大的上限）；graph lane 演算法以 lane 追蹤每個 commit 的期望 parent，`●` commit、`◆` merge、`│` 經過、`╯` 匯入，最多 8 條 lane，超出以 `…` 表示。commit 檔案以 `--name-status -z --diff-merges=first-parent --no-renames`。
   - `stash`：`stash list --format=%gd%x1f%gs`；push 一律 `--include-untracked`；apply／pop／drop 指定 `stash@{n}`。
   - `remote_ops`：push 預覽（remote 取上游，否則 `remote.pushDefault`、唯一 remote、`origin`；沒有上游時 `--set-upstream`；待推送 commit 為 `@{upstream}..HEAD` 或 `HEAD --not --remotes=<remote>`，最多 50 筆）；argv 固定為 `push [--set-upstream] <remote> HEAD:refs/heads/<branch>`，沒有任何 force 參數。pull 固定 `--ff-only --no-rebase`；fetch 為 `git fetch`。
   - `pr`：只在分支已推送（有上游且 ahead = 0）時建立草稿；remote 主機決定 `gh`／`glab`（F56 `classify_host`）；base 取 `refs/remotes/<remote>/HEAD`；標題：單一 commit 用其 subject，否則由分支名稱轉成句子；分支含 Jira key（F58 `extract_issue_key`）且標題沒有時加上 `KEY ` 前綴；內文為 commit 清單。`gh pr create --title --body --head [--base]`／`glab mr create --title --description --source-branch [--target-branch] --yes`，在倉庫目錄、`GH_PROMPT_DISABLED=1`、`NO_PROMPT=1` 下執行，從輸出擷取網址。
   - `exec`：`run_cancellable` 以 `process_group(0)` 啟動，stdin 可餵入資料；逾時或取消時對整個 process group 送 `SIGTERM`，0.8 秒後 `SIGKILL`（hook 的子程序一併結束，只結束 Wells 自己啟動的群組）；stdout／stderr 各保留 256 KiB。
   - `ops`／`outcome`：`GitOp` 列舉所有寫入，`steps()` 產生固定 argv；`needs_confirm()`＝discard、刪除分支、drop stash、push、建立 PR；`writes_remote()`＝push、建立 PR。期限：本機操作 60 秒、commit 15 分鐘、網路 5 分鐘（`ReviewOptions` 可調）。失敗分類：認證（`Authentication failed`、`terminal prompts disabled`、`publickey`、`gh auth login`…）、無法 fast-forward、push 被拒、本機變更會被覆寫、衝突、未合併、沒有上游、沒有可提交內容、缺少身分、hook 失敗、逾時、取消、找不到程式；每類有一句下一步說明（例如「Authentication failed — run `git push` in a terminal once…」），原始輸出另外顯示。
   - 寫入用的 git 子程序（`ReviewOptions::write_git_command`）：`PATH` 為登入 shell PATH（hooks 與 credential helper 需要）、`GIT_TERMINAL_PROMPT=0`、`GCM_INTERACTIVE=never`、`GIT_EDITOR=true`、`LC_ALL=C`，並移除繼承的 `GIT_DIR`／`GIT_INDEX_FILE` 等；git 執行檔先在登入 PATH 解析為絕對路徑。
2. **App（`ui/git_view/`）**：
   - 新 `Surface::Git(team)`：Team 標頭的 `Dashboard | Workflow | Git` 第三段、⌘⇧G（`git.open_view`，原本未被占用）、右上角 Git 圖示（顯示變更檔案數徽章；非 git 資料夾或遠端 Space 時變灰並以 tooltip 說明）、Git 面板的「Open full Git view」。目標資料夾：焦點 session 屬於該 Team 時用其 worktree／cwd，否則 Team 資料夾，否則沿用 F56 規則。`wells desktop state` 的 `surface` 為 `git`。
   - 右上角另有 Jira 圖示：開啟 ⌘⇧J 選擇器；沒有 `jira.json` 設定且搜尋 PATH 上沒有 `acli` 時變灰（每 30 秒檢查一次）。
   - 頁面：工具列（分支／追蹤、Refresh、Fetch、Pull、Push…、Create PR…）、執行中列（標籤、秒數、Cancel）、結果列（成功綠色／失敗紅色，失敗時顯示可捲動的完整輸出，hook 輸出即在此）、確認面板、分頁 Changes／Branches／History／Stashes。Changes：訊息框（多行、首行為摘要、超過 72 字提示、⌘↩ 提交）、Amend（空白時帶入上一則訊息）、Staged（Unstage、Unstage all）、Changes（Stage、Discard、Stage all、Discard all）、右側差異每個 hunk 有 Stage／Unstage hunk。所有載入與操作都在背景執行緒，以 generation 丟棄過時結果；同時只允許一個操作；完成後重新載入並刷新 F56 面板。
   - 文字輸入：訊息、分支名稱、stash 訊息、PR 標題與內文；Enter 在單行欄位送出、在多行欄位換行，Esc 離開欄位。
3. **動作（`keymap/git_actions.rs`）**：`git.open_view`（⌘⇧G）、`git.stage`／`git.unstage`（可選 `file`）、`git.commit`（可選 `message`、`amend`）、`git.switch_branch`、`git.create_branch`、`git.stash`、`git.stash_apply`、`git.stash_pop`、`git.fetch`、`git.pull` 直接執行（非同步）；`git.discard`、`git.delete_branch`、`git.stash_drop`、`git.push`、`git.create_pr` 只開啟 App 內的確認面板，`wells desktop run` 無法確認。參數型別新增 `bool`、`int`。
4. **除錯選擇器**：`git-view`、`git-tab-*`、`git-refresh`、`git-fetch`、`git-pull`、`git-push`、`git-create-pr`、`git-running`、`git-cancel`、`git-report`、`git-report-output`、`git-pending`、`git-confirm`、`git-pending-cancel`、`git-push-command`、`git-pr-title`、`git-pr-body`、`git-message`、`git-amend`、`git-commit`、`git-stage-<i>`、`git-unstage-<i>`、`git-discard-<i>`、`git-change-<i>`、`git-staged-<i>`、`git-hunk-<i>`、`git-branch-name`、`git-branch-create`、`git-switch-<i>`、`git-delete-<i>`、`git-commit-row-<i>`、`git-commit-file-<i>`、`git-branch-from-<i>`、`git-log-more`、`git-stash-*`、`top-git`、`top-git-badge`、`top-jira`、`git-open-full-view`、`team-Git-<team>`。

## Consequences
- **Positive**：完整的 Source Control 流程留在 Wells 內；hooks、憑證、簽章等完全沿用使用者的 git 設定；任何遠端寫入都需要人在 App 內點擊；長時間的 hook 不會凍結 UI 並可取消；沒有新依賴。
- **Trade-offs / Risks**：
  - 不支援 merge／rebase／cherry-pick／解衝突、遠端分支刪除、force push、submodule 操作；無法 fast-forward 時請使用者在終端處理。
  - 逐 hunk 只支援一般文字修改；新檔、rename、二進位與非 UTF-8 檔只能整檔暫存。
  - Log 只顯示 `HEAD` 可達的 commit（不含其他分支）；graph 超過 8 條 lane 時以 `…` 摺疊。
  - 右上角 Git 徽章需要定期執行 `git status`（沿用 F49 的節流與期限），即使 Git 面板未顯示。
  - 認證失敗只能提示在終端機執行一次；Wells 不保存或詢問任何密碼與權杖。
- **Verification**：
  - Unit（`review::workbench_tests`）：porcelain v2 -z 拆分與上限、hunk patch（CRLF、No newline、截斷、新檔／二進位／非 UTF-8／多檔拒絕）、diff 參數、graph lane（線性、merge、匯入、超寬）、log／name-status／branch refs／stash 解析、分支名稱、commit 訊息與 stdin、push remote 選擇與 argv、所有 `GitOp` 不含 force／`--no-verify`／`+refspec` 且需確認的清單固定、argv 與期限、失敗分類與說明、PR 草稿與 Jira key、`gh`／`glab` 參數；`desktop_actions` 的 `bool`／`int` 參數與 ⌘⇧G 預設。
  - GPUI headless（`ui/git_view/tests.rs`）：Team 標頭 Git 分段、右上 Git 徽章與 Jira 圖示、⌘⇧G 切換、Git 面板按鈕；點擊暫存檔案與 hunk、輸入訊息與 ⌘↩ 提交、hook 失敗輸出、Amend、Unstage all；`desktop run git.push`／`git.create_pr`／`git.discard` 只開啟確認面板，點擊 Confirm 後才推送到本機 bare 倉庫、呼叫假 `gh`、還原檔案；History 檔案差異、從 commit 建立分支、切換、刪除未合併分支需第二次確認、stash 與 drop。
  - TestSandbox 整合（`wells-cli/tests/git_workbench_cli.rs`）：真實 git 的 hunk 來回與過時 hunk、尚無 commit 的暫存與 amend、discard、hook 失敗輸出、慢 hook 取消（確認 hook 的子程序被結束）與逾時、髒工作樹切換分支、遠端分支追蹤、stash、以本機 bare 倉庫為 origin 的 push 預覽／push／fetch／pull／分歧／被拒、假 `git-remote-fake` 的認證失敗（確認 `GIT_TERMINAL_PROMPT=0`）、merge commit 的檔案、假 `gh`／`glab` 建立 PR/MR。所有測試使用沙盒 `GIT_CONFIG_GLOBAL`、`GIT_CONFIG_NOSYSTEM=1`，搜尋 PATH 只含假 CLI 目錄與 `/usr/bin:/bin`，不連網、不呼叫真實 `gh`／`glab`／agent CLI。

## Amendment (2026-12-21)
目標資料夾規則由 ADR-0040 的 Amendment 取代：情境中的 Team（焦點成員的 worktree，否則 Team 資料夾），否則 Space 資料夾；不再使用焦點 session 的 cwd。Git 頁另有 `Graph | Changes` 模式與非 git 資料夾狀態，見 ADR-0040。
