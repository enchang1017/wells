# F66 — 完整 Git 工作台

- **Status**: `done`
- **Dependencies**: F56
- **ADR**: [ADR-0039](../docs/adr/ADR-0039-git-workbench.md)
- **後續**: [F67](./F67-git-graph-view.md)／[ADR-0040](../docs/adr/ADR-0040-git-graph-view.md) 以 commit graph 單一畫面取代本項的 Changes／Branches／History／Stashes 分頁，並補上 merge／rebase／衝突處理；本項的 `GitOp`、確認規則與期限沿用。

> 需求原以「F62」提出；`F62` 已是「全介面 GUI 互動點擊、快捷鍵與原生 Metal 畫面回歸測試」（done），故改用下一個可用編號 `F66`。

## Definition of Done

- [x] 整頁 Git 視圖：Team 標頭 `Dashboard | Workflow | Git` 第三段、⌘⇧G（`git.open_view`）、右上角 Git 圖示（變更數徽章）與 Git 面板的「Open full Git view」；右上角 Jira 圖示開啟選擇器，不可用時變灰
- [x] Stage／Commit：Staged 與 Changes、逐檔與逐 hunk 暫存／取消暫存、需確認的 discard、全部暫存／取消、多行訊息與 ⌘↩、Amend、hook 輸出、背景執行可取消
- [x] 分支（本機＋遠端、切換、建立、刪除 `-d` 後才第二次確認 `-D`）、含 graph lane 的 Log（300 筆、Load more、點擊看檔案與差異）、Stash（push、apply、pop、需確認的 drop）
- [x] Push（預覽、必要時 set-upstream、絕不 force）、Pull（`--ff-only`）、Fetch、以 `gh`／`glab` 建立 PR/MR（預填、Jira key 前綴、預覽＋確認）；遠端寫入不能經由 `wells desktop run` 完成
- [x] 補齊單元、GPUI headless 與 TestSandbox 整合測試，記錄驗收結果

## 驗收結果 (2026-12-20)

- **ADR**：已審查 `ADR-0036`（背景載入與期限）、`ADR-0037`（受限執行器、唯讀審查）、`ADR-0038`（寫入先預覽、點擊確認、分支 Jira key）、`ADR-0031`（桌面控制端點）；建立 `docs/adr/ADR-0039-git-workbench.md` 並加入索引。ADR-0037 的「唯讀紀律」改由 ADR-0039 的確認規則取代：讀取仍維持唯讀，寫入集中在 `GitOp`。
- **實作**：
  - `wells-app::review`（無 GPUI）新增 `status`（porcelain v2 -z）、`hunks`（單一 hunk patch）、`commit`、`branches`、`log`（graph lane）、`stash`、`remote_ops`（push 預覽、pull／fetch）、`pr`（PR/MR 草稿與建立）、`exec`（process group、取消、逾時）、`ops`（`GitOp` 固定 argv）、`outcome`（失敗分類與說明）；`ReviewOptions` 新增 `op_timeout`（60s）、`commit_timeout`（15 分鐘）、`network_timeout`（5 分鐘）與 `write_git_command`（登入 PATH、`GIT_TERMINAL_PROMPT=0`、`GCM_INTERACTIVE=never`、`GIT_EDITOR=true`）。
  - App：`ui/git_view/`（狀態與背景載入、操作與確認、文字輸入、工具列／結果／確認面板、Changes、差異與 hunk 按鈕、Branches／History／Stashes、右上角圖示）；`Surface::Git`（`wells desktop state` 的 `surface` 為 `git`、指令面板可搜尋「Git」視圖）；Team 標頭第三段；Git 面板「Open full Git view ⌘⇧G」。右上角 Git／Jira 圖示同時出現在終端分頁列與 Dashboard／Workflow／Git 頁首。
  - 動作（16 個）：`git.open_view`（⌘⇧G，原本未被占用）、`git.stage`、`git.unstage`、`git.discard`、`git.commit`、`git.switch_branch`、`git.create_branch`、`git.delete_branch`、`git.stash`、`git.stash_apply`、`git.stash_pop`、`git.stash_drop`、`git.fetch`、`git.pull`、`git.push`、`git.create_pr`；discard、刪除分支、drop stash、push、建立 PR 只開啟 App 內確認面板。桌面動作參數新增 `bool`、`int` 型別。
  - 測試輔助：`wells-test-harness` 新增 `wait_until_blocking`。
  - 文件：`crates/wells-cli/assets/SKILL.md` 的 Review 段落改寫並新增 Git workbench 段落與 `git.*` 指令；`docs/herdr-migration.md` 的 ⌘⇧E 列補上整頁工作台（統計不變）。
- **對照使用者需求**：
  1. 整頁 Git 視圖：Team 標頭 Git 分段、⌘⇧G、右上角圖示、面板按鈕皆可開啟；目標為焦點 session 的 worktree／cwd，否則 Team／Space 資料夾 — 支援。
  2. Stage／Commit：逐檔、逐 hunk（`git apply --cached [--reverse]`）、discard 需確認、⌘↩、Amend、hook 失敗輸出、可取消 — 支援。
  3. 分支／Log／Stash：切換（工作樹有衝突時顯示 git 訊息與說明）、建立（HEAD 或任一 commit）、刪除（`-D` 需第二次確認）、graph log、stash — 支援。
  4. Push／Pull／Fetch／PR：僅明確按鈕；push 預覽與確認、絕不 force；pull 僅 fast-forward 並說明分歧；`gh`／`glab` 建立 PR/MR 並加 Jira key 前綴 — 支援；merge／rebase／解衝突 — 不支援（請在終端處理）。
- **Unit Tests**：`wells-app::review::workbench_tests` 17 項（porcelain v2 -z、hunk patch、hunk 拒絕條件、diff 參數、graph lane、log／name-status、branch refs、stash、分支名稱、commit 訊息、push remote 與 argv、無 force／`--no-verify`、argv 與期限、失敗分類、失敗說明、PR 草稿、`gh`／`glab` 參數）與 `desktop_actions::tests::git_workbench_actions_validate_bool_and_int_params` 通過；既有 keymap 註冊表完整性、衝突與文件動作 id 測試涵蓋新動作。
- **GPUI headless**（`ui/git_view/tests.rs`）4 項通過：`git_segment_top_icons_dock_button_and_cmd_shift_g_open_the_full_view`、`files_and_hunks_stage_and_cmd_enter_commits_with_hooks_reported`、`push_pr_discard_and_drops_only_run_after_an_in_app_confirm`、`branches_history_and_stashes_tabs_drive_real_git`。
- **TestSandbox 跨程序**（`crates/wells-cli/tests/git_workbench_cli.rs`）19 項通過：hunk 來回與過時 hunk、尚無 commit 的暫存與 amend、discard、hook 失敗輸出、慢 hook 取消（hook 子程序一併結束）、hook 逾時、髒工作樹切換與未合併刪除、遠端分支追蹤、stash 兩項、本機 bare origin 的 push 預覽／push、fetch＋pull／分歧、被拒的 push、假 remote helper 的認證失敗（`GIT_TERMINAL_PROMPT=0`）、log graph 與分頁、merge commit 檔案、假 `gh` 與假 `glab` 建立 PR/MR。所有測試只用沙盒 git 設定、本機 bare 倉庫與假 CLI，不連網、不呼叫真實 `gh`／`glab`／agent CLI。
- **手動**：未以真實視窗驗收（避免以使用者帳號推送或建立 PR）；畫面行為由 GPUI headless 測試覆蓋。
- **品質門檻（`./scripts/verify.sh`）**：Shell 語法檢查、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、804 項 unit／bin 測試與 198 項整合測試（0 failed）、`/tmp/w-*` 殘留檢查全數通過。

## Issue (2026-12-21)

Git 頁的目標資料夾、`Graph | Changes` 模式與非 git 資料夾狀態已在 F67 的 Issue 章節與 ADR-0040 Amendment 更新：所有 Git 介面（Git 頁、Git 面板、⌘⇧E）改用同一規則——情境中的 Team（焦點成員 worktree，否則 Team 資料夾），否則 Space 資料夾；不再使用焦點 session 的 cwd。
