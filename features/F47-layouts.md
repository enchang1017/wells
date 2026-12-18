# F47 — 可自訂版面

- **Status**: `done`
- **Dependencies**: F34, F41
- **ADR**: [ADR-0034](../docs/adr/ADR-0034-layout-profiles-and-dock-slots.md)

## Definition of Done

- [x] 提供預設版面複製、面板顯隱、調整、切換與重設
- [x] 使用者副本獨立保存，熱載入無效檔案時保留上版
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## Verification Results (2026-12-19)

- **ADR**：已審查 `ADR-0019`（動作註冊表）、`ADR-0030`（共享／本地版面分離）、`ADR-0031`（桌面控制端點）與 F34 偏好設定的載入／損毀不覆寫／原子寫入規則（F34 無獨立 ADR），建立 `docs/adr/ADR-0034-layout-profiles-and-dock-slots.md` 並加入索引。
- **實作**：`wells-app::layout_profiles`（模型、面板註冊表、內建版面 Default／Focus／Review、使用者檔案庫、控制器、動作對應）；`ui/layout_docks.rs`（停駐區可見度與尺寸、邊緣拖曳、每秒熱載入）；`ui/layout_settings.rs`（設定 › Workspace › Layout）；`ActionRegistry` 新增 `layout.switch`、`layout.duplicate`、`layout.reset`、`layout.toggle_panel`、`layout.resize`、`layout.delete`；`wells desktop state` 新增 `layout`。使用者副本存於 `~/.config/wells/layouts/<slug>.json`（`WELLS_LAYOUTS_DIR` 可覆寫）。
- **Unit Tests**：`wells-app::layout_profiles::tests` 16 項（解析與補齊、夾限、未知面板／欄位往返、9 種結構錯誤、slug 與檔名衝突、路徑解析、副本獨立、編輯內建自動複製、重設、驗證失敗不建立副本、循環切換、熱載入保留上版且不覆寫損毀檔、新檔錯誤與名稱衝突、刪除、無資料夾、執行期註冊面板、動作參數）；`desktop_actions::tests::layout_dock_and_size_kinds_are_validated`。全部通過。
- **GPUI headless**（`crates/wells-app/src/ui/layout_tests.rs`）5 項通過：`switching_layouts_changes_rendered_docks_and_persists_choice`（Focus 隱藏側欄、Review 顯示 440 px Inspector、`layout.json` 記錄 `layout_profile`）、`dragging_a_dock_edge_resizes_and_survives_restart`（拖曳左緣至 350 px、右緣至 500 px，寫入 `default-copy.json`，重開視窗後保留）、`toggling_panels_and_hot_reload_keep_the_last_good_layout`、`palette_and_settings_drive_layouts_without_parameters`、`toggle_sidebar_explains_a_dock_without_the_teams_panel`。
- **TestSandbox 跨程序**（`crates/wells-cli/tests/layouts_cli.rs`）2 項通過（0.92s）：`layout_actions_switch_duplicate_resize_and_reset_through_the_cli`（真實 `DesktopControlServer`＋`wells desktop run layout.switch -p name=Focus`、`layout.resize` 自動建立 `focus-copy.json`、`layout.reset`、`ActionFailed` 與參數錯誤、`actions` 清單）、`hot_reload_keeps_the_previous_layout_when_a_file_turns_invalid`（檔案改為無效 JSON 後 `state` 仍為上版、`diagnose` 顯示 keeping the last good version、編輯被拒且檔案位元組不變；改回有效內容後立即生效）。
- **品質門檻（`./scripts/verify.sh`）**：Shell 語法檢查、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、695 項 unit／bin 測試與 145 項整合測試（0 failed）、`/tmp/w-*` 殘留檢查全數通過；另以 `cargo check -p wells-app --features gui-visual --bin wells-gui-visual` 確認視覺測試 binary 可編譯。
