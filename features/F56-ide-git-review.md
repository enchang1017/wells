# F56 — IDE 跳轉、變更檢視與審查流程

- **Status**: `done`
- **Dependencies**: F41, F49
- **ADR**: [ADR-0037](../docs/adr/ADR-0037-ide-jump-and-read-only-review.md)

## Definition of Done

- [x] ⌘⇧E 開啟目前工作目錄，顯示專案與單一 Session 變更
- [x] 支援工作樹、分支、差異與合併請求檢視，無權限時清楚提示，不自動推送
- [x] 補齊單元與 TestSandbox 整合測試，記錄對照原工作流的驗收結果。

## 驗收結果 (2026-12-20)

- **ADR**：已審查 `ADR-0029`（Space 綁定資料夾、Team 依 `cwd` 篩選）、`ADR-0031`（桌面控制端點）、`ADR-0033`（遠端 Space 不在本機）、`ADR-0036`（內建 Git 面板、背景載入與期限），建立 `docs/adr/ADR-0037-ide-jump-and-read-only-review.md` 並加入索引。
- **實作**：
  - `wells-app::review`（無 GPUI 依賴）：受限執行器（期限＋輸出上限，沿用 F49 的讀取／等待輔助函式）、`git status --porcelain=v2 --branch` 分支與上游 ahead/behind、`git worktree list --porcelain`、單檔 unified diff（800 行、1 MiB、每行 400 字；未追蹤與尚無 commit 用 `--no-index /dev/null`）、遠端主機判斷（`github.com` → `gh`、含 `gitlab` → `glab`、其他 → 不支援）、`gh pr view --json`／`glab mr view --output json` 與 CI 摘要、stderr 分類（無 PR、未登入、無權限、逾時、失敗）、編輯器偵測（code → cursor → zed → Finder）與 `https://` URL 開啟。
  - App：Git 面板新增變更來源（Session 或 Space 資料夾）與「Open ⌘⇧E」、分支追蹤、PR/MR 列（可點擊開啟、依 CI 上色；其他狀態灰色說明）、工作樹清單；點擊檔案顯示差異（Open／Copy path／×）。側欄 Team 名稱旁顯示 `main ↑2 ↓1`（背景載入、15 秒節流）。搜尋 `gh`／`glab`／編輯器使用登入 shell `PATH`，Wells 不保存權杖、不執行 push／fetch／建立 PR。
  - 動作：`git.open_in_editor`（⌘⇧E，可選 `path`）、`git.show_diff`（可選 `file`）、`git.open_pr`；`wells desktop state` 新增 `git_branch`、`review`（文字輸出 `branch`／`review` 列）。
  - 測試輔助：`wells-test-harness` 新增 `write_script`（假 CLI）、`wait_for_file`、`TestSandbox::isolated_git_env`（沙盒 `GIT_CONFIG_GLOBAL`、`GIT_CONFIG_NOSYSTEM=1`）與 `TestSandbox::git_command`（另外移除 git hook 匯出的 `GIT_DIR`、`GIT_INDEX_FILE` 等變數，pre-commit 中執行連結工作樹測試時需要）；`GitLoadOptions` 新增 `env`。
  - 文件：`crates/wells-cli/assets/SKILL.md` 新增 Review 段落與 `git.*` 指令；`docs/herdr-migration.md` 新增「open in editor (⌘⇧E)」對照列，supported 48 → 49。
- **對照原工作流（Herdr ⌘⇧E → 檢查變更 → 看 PR／CI）**：
  1. ⌘⇧E：以焦點 session 的 worktree／cwd（否則 Space 資料夾）開啟編輯器，同時顯示 Git 面板 — 支援（GPUI 測試以假 `code` 驗證參數為倉庫路徑）。
  2. 專案與單一 session 變更：Git 面板跟隨焦點 session，來源列標示 session 名稱或 Space 資料夾；點擊檔案看差異 — 支援。
  3. 分支／上游：面板與側欄顯示 ahead/behind；只依本機已 fetch 的資料 — 部分（不會自動 fetch）。
  4. 工作樹：兩個以上時列出並標示目前所在者 — 支援（僅檢視，不建立／刪除）。
  5. PR/MR 與 CI：`gh`／`glab` 已登入時顯示編號、狀態、CI 摘要並可在瀏覽器開啟；缺少 CLI、未登入、無權限、不支援的主機皆顯示說明 — 支援；建立 PR、推送、合併 — 刻意不支援（唯讀）。
- **Unit Tests**：`wells-app::review::tests` 14 項全部通過：`porcelain_v2_headers_give_branch_upstream_and_ahead_behind`、`worktree_list_parses_branches_detached_bare_and_flags`、`unified_diff_lines_are_classified_counted_clipped_and_capped`、`diff_args_compare_with_head_or_with_nothing_for_new_files`、`remote_hosts_choose_github_gitlab_or_unsupported`、`gh_json_maps_state_draft_and_check_rollup`、`glab_json_maps_state_draft_and_pipeline`、`cli_errors_become_login_permission_or_missing_pr_states`、`forge_state_summaries_explain_every_grey_state`、`forge_loader_handles_missing_cli_login_unsupported_and_detached`、`forge_loader_gives_up_on_a_slow_cli`、`editor_plans_prefer_code_cursor_zed_then_finder`、`urls_must_be_https_without_whitespace`、`bounded_runner_reports_missing_programs_timeouts_and_caps_output`；`keymap` 與 `desktop_actions` 既有的註冊表完整性、快捷鍵衝突與文件動作 id 測試涵蓋新動作。
- **GPUI headless**（`crates/wells-app/src/ui/review_tests.rs`）4 項通過：`cmd_shift_e_opens_the_folder_in_the_editor_and_shows_its_changes`、`clicking_a_changed_file_shows_its_bounded_diff`、`pr_status_uses_gh_read_only_and_explains_missing_login`、`sidebar_team_rows_show_branch_with_ahead_and_behind`；既有 `panel_tests`（6）、`gui_regression` 等全部通過。
- **TestSandbox 跨程序**（`crates/wells-cli/tests/review_cli.rs`）8 項通過（1.2s）：
  - `branch_tracking_follows_a_real_upstream`：本機 bare 上游、push 後分歧為 `main ↑2 ↓1`、分離 HEAD、非倉庫錯誤。
  - `linked_worktrees_are_listed_with_their_branches`：`git worktree add -b feat` 後列出兩個工作樹，連結工作樹無上游。
  - `file_diffs_cover_modified_deleted_renamed_untracked_and_binary`、`file_diffs_are_capped_handle_unborn_repos_and_time_out`：真實 git 的各種變更、200 000 行檔案觸發 1 MiB 上限、尚無 commit、1 ms 期限在 2 秒內回報逾時。
  - `github_status_comes_from_fake_gh_and_never_writes`、`gitlab_status_uses_glab_and_unknown_hosts_are_explained`：假 `gh`／`glab` 在倉庫目錄被呼叫，無 PR／403／401／draft＋CI／pipeline failed，紀錄中沒有 push、create、merge、token；Bitbucket 與無 remote 的說明。
  - `editors_and_urls_launch_only_tools_on_the_given_path`：只在給定 PATH 中尋找，沒有編輯器時用假 `open`，cursor 優先於 zed 且只啟動一個，拒絕非 https URL。
  - `desktop_cli_reports_branch_and_review_and_opens_the_pr`：真實 `wells desktop state` 顯示 `branch     main` 與「Install the `gh` CLI」，`run git.open_pr` 回 `ActionFailed`；加入假 `gh` 後 JSON 的 `git_branch`／`review` 正確，`run git.open_pr` 以假 `open` 開啟 PR 網址；相對路徑參數回 `InvalidActionParams`。
  - 所有測試只使用沙盒 git 設定與假 CLI，沒有呼叫真實 `gh`／`glab`、網路、編輯器或 Finder。
- **手動**：未以真實視窗驗收（避免在使用者桌面開啟編輯器、Finder 與以使用者帳號呼叫 `gh`）；畫面行為由 GPUI headless 測試覆蓋。
- **品質門檻（`./scripts/verify.sh`）**：Shell 語法檢查、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、759 項 unit／bin 測試與 174 項整合測試（0 failed）、`/tmp/w-*` 殘留檢查全數通過。
