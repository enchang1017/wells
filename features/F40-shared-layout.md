# F40 — 多視窗共享版面

- **Status**: `done`
- **Dependencies**: F27, F39

## Definition of Done

- [x] 由同一來源保存機器空間、分頁和分割，焦點及縮放各自獨立
- [x] 兩個客戶端並行更新、斷線重連及版本遷移不遺失工作
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## 驗收結果

- **ADR**：審查 ADR-0013、ADR-0017、ADR-0028、ADR-0029 後新增 [ADR-0030](../docs/adr/ADR-0030-daemon-hosted-shared-layout.md)，並登錄於 `docs/adr/README.md`；ADR-0017 加註保存來源改由 ADR-0030 定義。
- **Protocol**（`crates/wells-protocol/src/layout.rs`）：新增 `layout.get`、`layout.update`、`layout.watch`（`ALL_METHODS` 26 → 29）與錯誤碼 `-32007 LayoutConflict`，OpenRPC schema 同步。
- **Daemon**（`crates/wells-core/src/layout_store.rs`）：不透明 JSON 文件＋修訂號，原子寫入 `<state_dir>/layout/shared-layout.json`，損毀檔改名保留。
- **App**：`shared_layout`（共享／本地狀態分離、文件編解碼與遷移）、`layout_ids`（每客戶端 tag 的 id 命名空間）、`layout_merge`（純三方合併）、`layout_sync`／`layout_sync_worker`（背景同步與重連）、`ui/layout_sync.rs`（桌面 App 接線）。
- **實際執行**（2026-12-19，`main`）：
  - `cargo fmt --all -- --check`：通過
  - `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets -- -D warnings`：通過，0 警告
  - `cargo test --workspace`：697 passed，0 failed
  - 新增單元測試：`layout_store` 7、`layout_ids` 4、`shared_layout` 7、`layout_merge` 16、`layout_sync_worker` 1、protocol `layout` 4（含 OpenRPC 與衝突資料）
  - `cargo test -p wells-app --test shared_layout_sync`（TestSandbox 真實 daemon）3/3 通過，連續重跑 5 次皆通過：
    - 兩個客戶端並行新增分頁與分割皆保留，各自的目前分頁與焦點不受對方影響，pane id 無碰撞，daemon 文件不含 `focused_pane`。
    - daemon 停止後兩端離線，A 離線新增含 session 的分頁；daemon 重啟後修訂號與文件保留，B 重連後再編輯，最終兩端都有重啟前、離線與重啟後的分頁及 session。
    - 舊版 v3 文件經 App 遷移並升級為 `schema_version: 1`；`schema_version: 99` 的文件讓舊客戶端進入唯讀，修訂號與內容皆未被覆寫。
- **未納入**：App 內「New Window」多視窗動作（兩個 App 程序已可共享同一版面；日後每個視窗各持一個 `LayoutSync` 即可）。
