# F48 — 擴充面板與權限

- **Status**: `done`
- **Dependencies**: F47
- **ADR**: [ADR-0035](../docs/adr/ADR-0035-sandboxed-extension-panels.md)

## Definition of Done

- [x] 定義受限面板、狀態、動作及檢查工具，分開授權網路、檔案與程序
- [x] 驗證故障隔離、撤銷、熱載入及舊版相容，未批准程式碼不能執行
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## Verification Results (2026-12-19)

- **ADR**：已審查 `ADR-0019`（動作註冊表）、`ADR-0029`～`ADR-0034`（Space 範圍、共享／本地版面分離、桌面控制端點與 socket 保護、Skill 文件防漂移、遠端 Space、版面停駐區與熱載入），建立 `docs/adr/ADR-0035-sandboxed-extension-panels.md`（含威脅模型與不在防護範圍的項目）並加入索引。
- **實作**：
  - `wells-core::extensions`：manifest v2（v1 自動轉換、較新版本明確拒絕）、全資料夾內容雜湊與批准檔（`<state>/extensions/approvals.json`，釘選雜湊與要求／授予權限，損毀即 fail closed）、每次啟動複製並重新驗證快照、依授權產生 `sandbox-exec` SBPL（網路僅 IP、Unix socket 永遠拒絕、檔案讀寫路徑、`process` 控制 fork／exec）、NDJSON 協定驗證與速率限制、受監督子程序（ping／卡住偵測、洪水停止、退避重啟與上限、process group 終止）、每 500 ms 對帳的熱載入與 `status.json`。
  - `wells-cli`：`wells ext list|inspect|approve|revoke|logs`（`--json`、`--without`、`--expect-hash`、非互動必須 `--yes`，否則結束碼 2）。
  - `wells-app`：`ext:<name>.<panel>` 面板註冊／移除（`LayoutProfiles::unregister_panel`）、左／右／底部停駐區繪製擴充面板（狀態點、錯誤、項目、動作按鈕）、設定 › Workspace › Extensions（Approve & run／Revoke／Restart 與權限清單）、`extension.invoke` 動作、`sessions.read`／`layout.read` 狀態快照、`wells desktop diagnose` 來源 `extensions`。
  - 文件與範例：`docs/extensions.md`、`examples/extensions/hello/`。
- **Unit Tests**：`wells-core::extensions::tests` 23 項（manifest 解析／轉換／版本／結構、權限、面板與動作錯誤；權限保留；雜湊與權限釘選與竄改；批准檔往返、`0600`、撤銷、損毀；雜湊涵蓋新增檔案與可執行位元、拒絕符號連結；唯讀快照；目錄快取；SBPL 各權限組合與跳脫；路徑展開；缺少 `sandbox-exec`；訊息驗證與編碼；速率限制；退避；讀取端丟棄過大行與佇列滿；狀態推導；資料夾解析）、`wells-app::extension_panels::tests` 3 項。全部通過。
- **TestSandbox 跨程序**（真實 `sandbox-exec` 子程序與 `wells` binary；網路測試只連本機 listener）：
  - `crates/wells-cli/tests/extensions_cli.rs` 10 項通過（0.80s）：`unapproved_extension_never_runs_and_cli_requires_explicit_confirmation`、`approved_extension_renders_panel_receives_invocations_and_is_inspectable`、`revoking_stops_the_process_and_hides_panel_content`、`editing_code_invalidates_approval_and_changed_code_never_runs`、`legacy_v1_manifest_loads_and_runs_without_permissions`、`missing_sandbox_exec_fails_closed`、`cli_lists_invalid_extensions_and_refuses_to_approve_them`、`cli_approval_can_withhold_permissions_and_reports_errors_as_json`、`state_snapshots_reach_only_extensions_granted_that_scope`、`bundled_example_extension_runs_and_handles_actions`。
  - `crates/wells-cli/tests/extensions_sandbox.rs` 7 項通過（1.99s）：`process_only_grant_denies_network_unix_sockets_and_ungranted_files`（TCP、Unix socket、範圍外寫入、未授予讀取皆被拒，私有資料夾可寫）、`network_and_file_grants_open_only_what_was_granted`（TCP 與授予路徑開放、Unix socket 仍拒絕）、`withholding_network_at_approval_is_enforced`、`without_process_permission_subprocesses_cannot_start`、`crash_loop_hits_the_restart_cap_without_affecting_a_healthy_extension`、`malformed_oversized_and_undeclared_messages_are_dropped_and_counted`、`hung_and_flooding_extensions_are_stopped`。
- **GPUI headless**（`crates/wells-app/src/ui/extension_tests.rs`）2 項通過：`approved_extension_panel_renders_in_a_dock_and_buttons_invoke_actions`（`layout.toggle_panel` 放進底部停駐區後繪製面板與項目，點擊 Refresh 後擴充回應更新，`extension.invoke` 與 `ActionFailed`）、`settings_approve_and_revoke_control_whether_the_panel_runs`（批准前不繪製、不建立快照；設定頁 Approve 後執行；Revoke 後面板移除、程序結束）。
- **手動（隔離環境）**：以 `WELLS_EXTENSIONS_DIR`／`WELLS_STATE_DIR`／`HOME` 指向 scratch 目錄，對 `examples/extensions/hello` 執行 `wells ext list`、`inspect`、無 `--yes` 的 `approve`（結束碼 2）、`approve --yes --without network`、`revoke`、`logs`，輸出符合預期。
- **品質門檻（`./scripts/verify.sh`）**：Shell 語法檢查、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、723 項 unit／bin 測試與 162 項整合測試（0 failed）、`/tmp/w-*` 殘留檢查全數通過。
