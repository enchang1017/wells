# F58 — 工作單與團隊開發流程

- **Status**: `done`
- **Dependencies**: F36, F48, F56
- **ADR**: [ADR-0038](../docs/adr/ADR-0038-jira-issue-workflows.md)

## Definition of Done

- [x] ⌘⇧J 開啟工作單，支援搜尋、查看、選取後啟動工作範本
- [x] 預覽指派、狀態變更與留言內容，經明確操作才送出，測試重試去重與權限拒絕
- [x] 補齊單元與 TestSandbox 整合測試，記錄對照原工作流的驗收結果。

## 驗收結果 (2026-12-20)

- **ADR**：已審查 `ADR-0020`（範本與首次訊息 `arg`／`stdin`）、`ADR-0035`（權限與不保存明文秘密）、`ADR-0036`（背景載入、期限與輸出上限）、`ADR-0037`（分支追蹤、受限執行器、唯讀紀律），建立 `docs/adr/ADR-0038-jira-issue-workflows.md` 並加入索引。
- **實作**：
  - `wells-core::jira`（CLI 與 App 共用、無新依賴）：`jira.json` 設定（`WELLS_CONFIG_DIR`，0600、原子寫入、https 或 loopback http）、Keychain 權杖（`security -i` 由 stdin 寫入，service `wells.jira`，`WELLS_KEYCHAIN_COMMAND` 可替換）、`curl --disable --config -`（URL、認證標頭與 body 只在 stdin）、Cloud（Basic email:token、`/rest/api/3/search/jql`、ADF 描述）與 Data Center（Bearer PAT、`/rest/api/2/search`）、401／403／404／逾時／網路錯誤分類、已登入的 `acli` 優先用於讀取（失敗退回 REST）、分支 key 偵測與 `<KEY>-<slug>`、`WriteIntent` 預覽與 `dedup_id`、`WriteLedger`（Pending／Sent，重試前先向 Jira 驗證）。
  - `wells-app::issues`：在 Space 資料夾倉庫建立或重用 `.worktrees/<KEY>-<slug>`（只用本機 git、加入 `.git/info/exclude`）、以 F36 `issue` 範本或預設 agent 產生指令並把工作單作為最後一個參數（首次訊息）、loopback 安全的瀏覽器連結。
  - App：⌘⇧J 浮層（搜尋、清單、詳情、Start／Open／Assign／Transition／Comment），寫入只產生預覽、只有點擊 Confirm 才送出；Team 標題下方顯示 `KEY · 標題 · 狀態`（狀態上色、可點擊開啟）；`issues.open`（⌘⇧J）、`issues.start`、`issues.open_in_browser` 動作；`wells desktop state` 新增 `issue`。`agent.next_attention` 由 ⌘⇧J 改為 ⌘⌥J。`launch_folder_in_new_tab` 由啟動器抽出共用。
  - CLI：`wells jira login|status|logout`（權杖從 stdin 讀取，登入前先驗證）。
  - 測試輔助：`wells-test-harness` 新增 `FakeHttpServer`（loopback HTTP/1.1）、有狀態的 `FakeJira`（搜尋、工作單、轉換、指派、留言、401／403／延遲旋鈕）與 `write_fake_security`。
  - 文件：`SKILL.md` 新增 Issues 段落；`docs/herdr-migration.md` 新增「issues (⌘⇧J)」列（partial：僅 Jira），partial 11 → 12。
- **對照原工作流（Herdr ⌘⇧J → 選工作單 → 開分支與 agent → 回寫狀態與留言）**：
  1. ⌘⇧J 預設列出「指派給我且未完成」、可用文字或 key 搜尋 — 支援（GPUI 測試）。
  2. 查看摘要、狀態、指派人、描述（上限 4000 字） — 支援。
  3. 選取後開工：建立 `AB-1-fix-login-crash` 工作樹與分支、以 `AB-1` 為 Team 在新分頁啟動 agent，首次訊息含 key、標題、網址與描述 — 支援（不 push）。
  4. 指派給自己、轉換狀態、留言：預覽 → 點擊 Confirm → 送出；逾時後再按 Confirm 不重複留言；403 清楚顯示 — 支援。
  5. 側欄 Team 顯示分支連結的工作單並可在瀏覽器開啟 — 支援。
  6. GitHub／GitLab issues — 不支援（本次只做 Jira）。
- **Unit Tests**：`wells-core::jira::tests` 14 項全部通過：`site_urls_are_normalized_and_flavor_is_inferred`、`config_round_trips_with_private_permissions`、`base64_matches_rfc_4648_vectors`、`issue_keys_are_found_in_branch_names`、`branch_names_use_key_and_a_bounded_slug`、`queries_become_default_key_or_text_jql`、`issues_parse_from_v3_adf_and_v2_text`、`lists_transitions_myself_and_errors_parse`、`curl_config_carries_auth_on_stdin_and_quotes_bodies`、`replies_and_curl_exits_are_classified`、`write_previews_and_dedup_ids_are_stable_per_preview`、`ledger_persists_and_stays_bounded`、`tokens_are_validated_before_reaching_the_keychain`、`first_message_carries_key_title_url_and_description`；`wells-app::issues::tests` 4 項通過：`default_agent_gets_the_issue_as_its_last_argument`、`project_issue_template_wraps_the_issue_and_forces_arg_mode`、`issue_links_need_a_key_and_a_safe_site`、`worktrees_are_created_once_then_reused_and_excluded`；`keymap`、`desktop_actions` 既有的註冊表、快捷鍵衝突與文件動作 id 測試涵蓋新動作。
- **GPUI headless**（`crates/wells-app/src/ui/issues_tests.rs`）5 項通過：`cmd_shift_j_lists_my_open_issues_and_searches`、`missing_login_and_rejected_tokens_are_grey_states`、`writes_need_a_confirm_click_and_are_sent_once`（Enter 不會送出、指派只送一次、留言逾時後再確認不重複且帶 `wells.dedup`、403 顯示且狀態未變）、`start_creates_the_issue_worktree_and_launches_the_agent`（範本指令為 `/usr/bin/true`，不啟動真實 agent）、`team_header_shows_the_branch_issue_and_opens_it`（`feature/AB-1-fix-login` → `AB-1 · Fix login crash · In Progress`、假 `open` 收到 `/browse/AB-1`、`desktop state` 的 `issue`）；既有 `gui_regression` 的 attention 測試改用 ⌘⌥J。
- **TestSandbox 跨程序**（`crates/wells-cli/tests/jira_cli.rs`）5 項通過：
  - `login_status_logout_keep_the_token_in_the_keychain_only`：真實 `wells jira login` 以錯誤權杖失敗（401、不寫入），正確權杖顯示「as Ada Lovelace」；設定檔不含權杖、假 `security` 紀錄中沒有權杖且以 `-i` 寫入；`status --json` 檢查成功；`logout` 移除；Cloud 缺 email、http 網址被拒。
  - `rest_reads_and_searches_against_a_loopback_site`：未設定／無權杖、預設 JQL、文字搜尋、key、ADF／純文字、404、非法 key、轉換清單、每個請求都帶 Bearer；1 秒期限對 1.5 秒延遲回報逾時（< 4 秒）；關閉的連接埠回報網路錯誤。
  - `confirmed_writes_dedupe_retries_and_report_denial`：同一預覽確認兩次只送一次；留言逾時後重新開啟 ledger 再確認只有一則留言；403 回報權限拒絕並清除紀錄。
  - `acli_is_used_for_reads_and_rest_stays_the_only_writer`：未登入的 `acli` 被忽略；只有 `acli` 時唯讀、寫入回「run wells jira login」；兩者都有時讀取走 `acli`、寫入走 REST，`acli` 紀錄中只有 `auth status`／`search`／`view`。
  - `issue_start_passes_the_issue_to_the_agent_in_its_own_worktree`：真實 git 建立工作樹，假 agent 在工作樹中收到「Run the tests first.」＋工作單全文作為最後一個參數，換行完整。
  - 所有測試只使用 `FakeJira`（`127.0.0.1`）、假 `security`／`acli`／`open`／agent 與沙盒 git 設定，沒有連網、沒有使用真實 Keychain、`acli` 或使用者設定。
- **手動**：以暫存 `HOME`／`WELLS_CONFIG_DIR`／`WELLS_STATE_DIR` 與假 `security` 執行 `wells jira status --offline`（未設定、結束碼 1）與 `wells jira login`（空權杖被拒）；未以真實視窗、真實 Jira 或 Keychain 驗收。
- **品質門檻（`./scripts/verify.sh`）**：Shell 語法檢查、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、782 項 unit／bin 測試與 179 項整合測試（0 failed）、`/tmp/w-*` 殘留檢查全數通過。
