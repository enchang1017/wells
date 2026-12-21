# F67 — Git graph 單一畫面視圖

- **Phase**: Phase 11
- **Status**: `done`
- **Dependencies**: F66
- **ADR**: [ADR-0040](../docs/adr/ADR-0040-git-graph-view.md)

> 使用者回饋 F66 的整頁 Git 視圖「有點不好用」，要求參考 GitKraken 或 VS Code Git Graph：以 commit graph 為主的單一畫面，不用分頁。只參考互動方式，不沿用其品牌或外觀；配色與圖示用 Wells 的 `ThemePalette` 與 `assets/ui/*.svg` 風格。

## Definition of Done

- [x] 單一畫面三欄（可拖曳分隔線）：左側 ref 側欄（LOCAL 含 ↑↓ 與 HEAD、REMOTE 依 remote 分組、TAGS、STASHES、WORKTREES、可摺疊、過濾框；點擊選取並捲動、雙擊分支 checkout、右鍵選單）；中間虛擬化 commit graph（`uniform_list`、一萬筆以上、Load more、可調欄寬、無 lane 上限、彩色 lane、`canvas` 曲線、HEAD／merge／WIP 節點、All／Current 切換、ref pill、WIP 列、⌘F 或 `/` 搜尋、↑/↓／↩／Esc）；右側依選取顯示暫存區＋提交框或 commit 詳情，點檔案在中間顯示差異（返回、Esc、逐 hunk、unified／並排）
- [x] 標題列：Undo（未推送才可用、需確認）、Pull ▾（ff-only、rebase、fetch all）、Push ↑N、Fetch、Branch、Stash、Pop、Open/Create PR 與 PR 狀態 pill、repo 與分支、執行中轉圈
- [x] 右鍵選單：commit（detached checkout、建立分支／tag、cherry-pick、revert、reset soft/mixed/hard〔hard 兩次確認〕、複製 sha／訊息、開 PR）、分支（checkout、merge、rebase、改名、刪除〔-d 後 -D〕、push／set upstream、刪除遠端分支、與目前分支比較）、stash（apply、pop、drop、看差異）、tag（刪除、推送）
- [x] merge／rebase／cherry-pick／revert 衝突：偵測進行中狀態、橫幅 Continue／Abort／Skip、衝突檔案 Resolved／Ours／Theirs（需確認）／Editor
- [x] 安全規則沿用 F56／F58／F66：不自動碰遠端；遠端寫入與破壞性操作需 App 內確認；`wells desktop run` 只開確認；絕不 force push；`GIT_TERMINAL_PROMPT=0`、期限、可取消、一次一個操作、背景只讀
- [x] Git 面板、⌘⇧G、Team 標頭 Git 分段與右上圖示都開新視圖；新增 21 個 `git.*` 動作；更新 SKILL.md、`docs/herdr-migration.md`、F66／ADR-0039 交互參照
- [x] 原生 Metal 截圖（`scripts/gui-visual.sh git`）並人工檢視；單元、GPUI headless、TestSandbox 整合測試

## 驗收結果 (2026-12-20)

- **ADR**：審查 ADR-0039（`GitOp`、確認、期限）、ADR-0037（唯讀載入）、ADR-0038（寫入先預覽）、ADR-0016（原生截圖）；建立 `docs/adr/ADR-0040-git-graph-view.md` 並加入索引；ADR-0039 狀態註明版面由 ADR-0040 取代。
- **實作**：
  - `wells-app::review`（無 GPUI）新增 `graph`（lane 配置）、`refs`（ref pill、tag、remote 拆解、ahead/behind）、`conflict`（進行中狀態與 sequencer）、`history_op`／`history_ops`（`GitOp::History` 固定 argv）、`menu`（右鍵選單與對應操作）、`detail`（commit 詳情、numstat、分支比較）、`split_diff`（行號與並排）、`search`（相對時間、搜尋）；`log` 改為 `LogScope`（`--branches --remotes --tags HEAD` 或 `HEAD`）、`--decorate=full`、每頁 1000、上限 50,000；`PushPreview.source` 讓任一分支可推送；`PatchSource::Range`；stash 帶 sha 與 base；寫入的 `GIT_EDITOR`／`GIT_SEQUENCE_EDITOR` 改為 `:`。
  - App `ui/git_view/` 重寫：`model`、`load`（背景載入、refs 未變時重用 graph、首次自動選取）、`nav`（選取、鍵盤、搜尋）、`actions`（桌面動作）、`menu_ops`、`ops`、`render`（三欄與分隔線）、`render_toolbar`、`render_sidebar`、`render_graph`、`graph_paint`、`render_detail`、`render_wip`、`render_diff`、`render_overlay`、`widgets`、`visual`（`gui-visual` 截圖掛鉤）。新增圖示 `assets/ui/git-{undo,pull,push,fetch,branch,stash,pop,pr}.svg`。
  - 動作（新增 21 個）：`git.select_commit`、`git.checkout_commit`、`git.create_tag`、`git.delete_tag`、`git.push_tag`、`git.cherry_pick`、`git.revert`、`git.reset`、`git.undo_commit`、`git.merge`、`git.rebase`、`git.rename_branch`、`git.delete_remote_branch`、`git.pull_rebase`、`git.fetch_all`、`git.continue`、`git.abort`、`git.skip`、`git.resolve`、`git.log_scope`、`git.search`。
  - 截圖工具：`wells-git-visual`（`src/bin/git_visual/`，`gui-visual` feature），`scripts/gui-visual.sh git`，`docs/gui-testing.md`。
- **與 F66 的行為差異**：四個分頁改為單一畫面；有變更時預設選取 WIP 列，否則選取 HEAD；提交訊息分成 summary 與 description（以空行連接）；graph 為所有分支（可切回目前分支）且沒有 lane 上限；差異改在中間顯示；Stash 按鈕直接 stash（含未追蹤檔），訊息可經 `git.stash` 指定；需確認的操作經 `request_git_op` 會直接開啟確認框（F66 只顯示提示）；`git.stash_drop` 指定不存在的 index 會回錯誤。
- **Unit Tests**：`review::graph_tests` 13 項、`review::history_tests` 8 項；`review::workbench_tests` 的 graph 測試改為 `graph_lanes_follow_log_commits_without_a_lane_cap`；keymap 註冊表與文件動作 id 測試涵蓋新動作。
- **GPUI headless**：`ui/git_view/tests.rs` 4 項（F66 流程改在新畫面上）與 `ui/git_view/graph_view_tests.rs` 8 項（`keyboard_moves_the_selection_opens_diffs_and_escape_backs_out`、`context_menus_tag_cherry_pick_and_hard_reset_needs_two_confirms`、`the_wip_row_commits_and_undo_soft_resets_after_a_confirm`、`splitters_and_column_handles_resize_the_layout`、`ten_thousand_commits_render_through_the_virtualized_list_quickly`、`remote_and_destructive_desktop_actions_only_open_the_confirm`、`a_merge_conflict_shows_the_banner_and_resolves_with_ours_then_continue`、`the_sidebar_filters_selects_and_double_click_checks_out`）。
- **TestSandbox 跨程序**：`crates/wells-cli/tests/git_graph_cli.rs` 9 項（merge 衝突取一側後 continue、rebase 衝突 abort、cherry-pick 與衝突 skip、revert 含 merge、reset 三種與 Undo、tag 建立／推送到本機 bare／刪除、分支推送／改名／刪除遠端分支、分頁與 decorations、commit 詳情與分支比較）；`git_workbench_cli.rs` 19 項改用新 log API。只用沙盒 git 設定與本機 bare 倉庫，搜尋 PATH 只含假 CLI 目錄與 `/usr/bin:/bin`，不連網、不呼叫真實 `gh`／`glab`／agent CLI。
- **原生截圖**：`wells-git-visual` 以隔離的 `HOME`、`WELLS_STATE_DIR`、`WELLS_LOG_DIR`、`WELLS_SOCKET`、`WELLS_CONFIG_DIR` 與沙盒 git 設定執行，不啟動 daemon，存 10 張 PNG（graph 總覽、選取 merge commit、WIP 暫存、unified／並排差異、右鍵選單、搜尋、commit 並排差異、衝突橫幅、hard reset 第二次確認）並逐張檢視、修正（差異列填滿寬度、窄 graph 欄標題換行、完整 sha 換行、預設欄寬）。
- **品質門檻（`./scripts/verify.sh`／pre-commit）**：Shell 語法檢查、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`（另以 `--features gui-visual` 檢查截圖工具）、833 項 unit／bin 測試與 207 項整合測試（0 failed）、`/tmp/w-*` 殘留檢查。
- **已知限制**：Load more 以更大上限重新讀取；lane 不壓縮；衝突時 WIP 列不畫 `MERGE_HEAD`；rebase 期間 ours／theirs 意義相反只在確認文字說明；不支援互動式 rebase、squash、submodule、force push；工作區只有深色主題（Midnight、Black Gold），沒有淺色 Git 視圖。

## Issue (2026-12-21)：Git 頁只有變更、非 repo 只顯示 git 錯誤

使用者回饋「現在 git 頁面是只有變動才會出現，我想要 git graph 跟 git change 兩種」；在家目錄（非 repo）的 Space 打開 Git 頁只看到 `fatal: not a git repository…`，底部殘留「Showing Git Changes」。詳見 ADR-0040 Amendment。

- [x] 標題列 `Graph | Changes` 分段控制；Changes 為全寬工作區檢視（Unstaged／Staged 清單與逐檔操作、右側差異含逐 hunk、下方提交框），重用既有 WIP／差異／提交程式；模式在關閉再開後保留；WIP 列「Open in Changes →」；新動作 `git.show_graph`、`git.show_changes`（無預設快捷鍵）。
- [x] 單一資料夾規則（Git 頁、Git 面板、⌘⇧E）：情境中的 Team（焦點成員 worktree，否則 Team 資料夾），否則 Space 資料夾；不用 session 的 cwd。
- [x] 非 git 資料夾狀態：顯示規則與路徑、Set Space folder…（寫入 Space 資料夾）、Choose folder…（暫時）、其他 Space 的 repo；需要 repo 的標題列按鈕停用。
- [x] 暫時性訊息淡出（`flash_banner`）：「Showing <panel>」、成功結果、複製、開啟編輯器／網址等；確認提示隨確認框關閉清除，錯誤維持常駐。
- [x] 測試：`ui/git_view/modes_tests.rs` 5 項、`ui/git_view/target_tests.rs` 4 項、`review::workbench_tests` 1 項；`scripts/gui-visual.sh git` 新增並人工檢視 `11-changes-mode.png`、`12-not-a-repo.png`。
- 內容由 `render_git_content` 產生、與整頁外框分離，供之後 ⌘P 浮動視窗／分頁使用（尚未實作）。
