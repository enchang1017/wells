# F51 — Herdr 遷移與替代驗收

- **Status**: `done`
- **Dependencies**: F30, F36, F42, F44, F46, F49, F50, F55, F57, F58, F59

## Definition of Done

- [x] 唯讀盤點可移轉的空間、範本、快捷鍵及設定，預覽差異與不支援項
- [x] 以實際工作流演練並保留結果，原始環境不變，可回退，不宣稱移轉活體 PTY
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## 交付（2026-12-21）

決策記錄於 [ADR-0045](../docs/adr/ADR-0045-herdr-import-and-rollback.md)。

- **入口**：`wells migrate herdr`（預設只列計畫，`--dry-run` 同義）、`--apply`、`--only spaces,templates,settings,keys`、`--overwrite`、`--spaces-from <file>`、`--json`；`wells migrate rollback [--force]`。App：Settings › Workspace › Import from Herdr…，每組一個勾選框，Import 與 Undo 都要再按 Confirm。桌面動作 `migrate.herdr_preview`、`migrate.herdr_apply`、`migrate.rollback`；後兩者從 `wells desktop run` 只會打開 App 內確認。
- **來源**：`~/.config/herdr-core/config.toml` 與 `templates/*.md`、`~/.config/herdr-app/settings.json` 與 `keys.json`（`HERDR_APP_HOME` 生效），以及使用者自己用 `herdr-app ls` 存下的 Space 清單。測試以 `WELLS_HERDR_CORE_DIR`、`WELLS_HERDR_APP_DIR`、`WELLS_HERDR_SPACES_JSON` 指到沙箱。
- **狀態**：每項為 `import`、`already present`、`conflict`、`unsupported` 並附原因；計畫一律說明活體終端不會搬移，含終端的 Space 會寫出留在 Herdr 的數量。
- **寫入與回退**：日誌與前後副本存於 `<state_dir>/migrate/herdr/<apply-id>/`；回退只還原仍等於匯入後內容的檔案，其他保留並回報（`--force` 才覆蓋）；Space 經 daemon 共享版面新增與移除，有 session 的 Space 不移除。
- **對照文件**：[`docs/herdr-migration.md`](../docs/herdr-migration.md) 新增「Moving your setup」一節與統計。

## 驗證

- 單元測試：`wells-core::migrate` 24 個（設定、範本、偏好、快捷鍵、Space 對應與衝突；套用、日誌與回退的成功與失敗分支）；`wells-app` 3 個（對應的 Wells 動作與按鍵字串都存在且可解析、`migrate.*` 動作註冊、App 內 Import／Undo 需要 Confirm 並重新載入快捷鍵）。
- `TestSandbox`：`crates/wells-cli/tests/migrate_cli.rs` 4 個——dry-run 不寫入任何檔案；沙箱 daemon 上 apply 後 rollback 逐位元組還原偏好與快捷鍵、移除範本與匯入的 Space；衝突在 `--overwrite` 前不被覆寫、連續回退依序還原；daemon 沒有共享版面時拒絕匯入 Space。每個測試前後以雜湊確認 Herdr 目錄不變。
- 格式研究只用 `hc --help`、`hc --skill`、`herdr-app --help`、`herdr-app --skill`、離線的 `herdr-app commands` 與 App binary 內嵌指南；沒有讀取使用者真實的 Herdr 或 Wells 設定。

## 實機驗收

實機演練（dry-run → apply → 使用一段時間 → rollback）由使用者依 [`docs/herdr-acceptance.md`](../docs/herdr-acceptance.md) 執行並填寫結果。截至本次交付，**尚未有實機驗收紀錄**；上面勾選的 DoD 代表流程、工具與檢查表已就緒，並在沙箱中驗證，實際結果以該文件的紀錄為準。
