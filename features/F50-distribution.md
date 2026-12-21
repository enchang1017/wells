# F50 — 安裝、更新及回退

- **Status**: `done`
- **Dependencies**: F34, F39

## Definition of Done

- [x] 驗證 macOS 發行包、版本來源、CLI 與 daemon 配對，支援手動、通知及自動策略
- [x] 驗證升級失敗回退、保留使用者設定、工作不中斷與隱私選項
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## Issue #1 首階段交付

- [x] 鎖定 Cargo.lock，從 workspace 版本產生 Apple Silicon App、CLI 與 SHA-256 清單。
- [x] 解壓後檢查簽章、架構、版本和 App 內附 CLI 的位元組一致性。
- [x] 提供免 Rust 的安裝、手動更新與回退說明，安裝流程不會停止 daemon。
- [ ] 使用有效 Developer ID 與公證設定驗收正式發行包。
- [x] 完成通知、自動更新、故障回退及執行中工作的升級驗收。

預覽包使用臨時簽章。發行條件見 [ADR-0027](../docs/adr/ADR-0027-macos-distribution.md)。

公證被擋住：這台 Mac 沒有 Developer ID。`security find-identity -v -p codesigning` 回報 0 valid identities，因此 Developer ID 核取方塊維持未勾。

## 驗收（2026-12-20）

決策記錄於 [ADR-0041](../docs/adr/ADR-0041-local-updates-and-rollback.md)（延伸 ADR-0027）。

- **純決策**：`wells_core::distribution::plan_update` 不做 I/O。manual 模式不做背景檢查；背景只提供嚴格較新的版本；相同版本的不同 build 需要 `--rebuild`；automatic 模式需要相同的 Team ID 且沒有執行中的 session。
- **流程**：`wells_core::update` 處理 feed 清單（`wells-update.json`）、SHA-256 比對、bundle 與簽章驗證、暫存區安裝、`updates/previous/` 回退副本，以及配對 CLI 的替換。失敗時還原，不碰偏好設定、daemon 和 session。
- **入口**：`wells update status|policy|check|apply|auto|rollback`；App 的 Settings › Updates 區塊與頂部橫幅；背景檢查在啟動 30 秒後執行，之後每 6 小時一次，切換模式時會重新排程。
- **發行包**：`scripts/package-macos.sh` 在 `SHA256SUMS` 旁產生 `wells-update.json`，`scripts/test-macos-package.sh` 檢查清單中的版本、封存檔名與 digest。
- **本機安裝**：`scripts/install-local.sh` 先以 ad hoc 簽章，再用 `wells update apply --package <bundle> --rebuild` 安裝，保留回退副本。首次安裝（尚無 App）時直接複製。
- **Unit**（`cargo test -p wells-core --lib -- distribution update::`）：24 passed。涵蓋決策表、版本與 build 比較、網路開關、清單與 feed 驗證、封存檔位置、`SHA256SUMS`、plist、CLI 版本與 Team ID 解析，以及設定的原子寫入。
- **GUI**（`cargo test -p wells-app --lib ui::update_tests`）：2 passed。
  - `settings_change_the_policy_and_check_install_and_roll_back`：在 Settings 中切換策略與網路、檢查、安裝、回退，橫幅會顯示，偏好設定的位元組不變。
  - `manual_mode_never_starts_a_background_check`：manual 模式不寫入 `last-check.json`；切到 notify 後由背景檢查顯示橫幅，App 不變。
- **Integration**（`crates/wells-cli/tests/update_cli.rs` + `TestSandbox`、`FakeApp`、假 `codesign`、loopback `FakeHttpServer`）：8 passed。
  1. `a_local_package_installs_keeps_settings_and_rolls_back`
  2. `the_privacy_switch_and_manual_mode_keep_the_loopback_feed_untouched`：網路關閉或 manual 模式下，feed 收到 0 個請求。（Issue #2 改名，見下方）
  3. `notify_announces_and_automatic_installs_only_a_verified_publisher`
  4. `automatic_waits_for_running_sessions_and_a_manual_install_leaves_them_running`：有 session 時延後；手動安裝後 daemon pid 存活，session 仍在，`paired_with_cli` 為 true。
  5. `bad_checksums_broken_bundles_and_unsigned_apps_change_nothing`
  6. `a_failed_cli_swap_restores_the_previous_app`
  7. `a_bundle_path_with_a_paired_cli_updates_both_and_rollback_restores_both`
  8. `bad_feeds_are_rejected_before_anything_is_saved`
- **未完成**：Developer ID 簽章與公證仍被擋住（見上方）。

## Issue #2 正式發行 v0.2.0

決策記錄於 [ADR-0046](../docs/adr/ADR-0046-official-releases-and-default-update-channel.md)（修訂 ADR-0041）。

- **發行物**：`scripts/package-macos.sh` 另外產生 `Wells-<v>-macos-arm64.dmg`（含 `Applications` 連結），列入 `SHA256SUMS`；`WELLS_UPDATE_ARCHIVE_URL` 讓 `wells-update.json` 指向 GitHub 的絕對 https 下載網址。`scripts/test-macos-package.sh` 掛載 DMG 驗證後卸載。
- **預設**：未設定時 feed 為官方 GitHub latest release、模式 notify、允許背景檢查；使用者觸發的檢查與安裝不受網路開關限制；手動安裝接受 ad hoc 簽章，automatic 仍只通知。
- **App**：橫幅提供「Install update」；Settings › Updates 顯示實際 feed 與背景檢查狀態。
- **發行 workflow**：`release.yml` 以 `version`、`publish` 輸入建立正式（非 prerelease、`--latest`）的 `v<version>` release，附 DMG、ZIP、CLI tar.gz、`SHA256SUMS`、`wells-update.json`。
- **Integration** 測試 2 改為 `a_user_check_reaches_the_feed_with_background_checks_off_and_a_background_check_does_not`：網路開關關閉時，背景檢查不送請求，使用者檢查與 ad hoc 安裝會成功。測試 8 另外驗證未設定時的預設 feed 與 `--no-feed` 重設。
- **GUI** 新增 `the_banner_installs_an_ad_hoc_release_on_click` 與 `settings_describe_the_default_feed_and_background_checks`。
- **本機驗證**：`scripts/test-macos-package.sh --smoke` 產生並掛載 `Wells-0.2.0-macos-arm64.dmg`，checksum、bundle id、版本、簽章與 `Applications` 連結皆通過，卸載後無殘留。
