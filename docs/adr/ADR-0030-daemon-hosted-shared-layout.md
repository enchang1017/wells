# ADR-0030: Daemon 託管的共享版面、樂觀並行與三方合併（F40）

- **Status**: Accepted
- **Date**: 2026-12-19
- **Related Features**: `F40`, `F27`, `F39`

## Context
ADR-0013、ADR-0017 與 ADR-0029 把 Space → Tab → 遞迴分割樹存在每個 App 自己的 `~/.config/wells/layout.json`。同時開兩個客戶端（兩個 App 程序，或日後的多視窗）時：

- 兩邊各自讀寫同一個檔案，後寫者整份覆蓋先寫者，另一邊新開的分頁、分割與掛載的 session 直接消失。
- `PaneId`、tab id 與 `space-<n>` 都是「目前最大值 + 1」，兩個客戶端會同時配出相同的 id，合併時無法分辨。
- 焦點、縮放、目前 Space／分頁與面板開關也存在同一份 JSON，若直接共享，一個視窗切分頁會把另一個視窗一起拉走。
- ADR-0028 規定關閉窗格即終止 session，因此「誤刪」別人掛載中的 session 不只是畫面問題。

## Options Considered
1. **共享同一個 `layout.json`（檔案鎖＋檔案監看）**：不需改 daemon，但遠端 machine 與日後跨機器客戶端無法共用；檔案監看與鎖在 macOS 上易出現遺漏事件。
2. **Daemon 託管不透明文件＋修訂號（optimistic concurrency）＋客戶端三方合併**：daemon 只負責保存與序列化寫入，版面語意留在 App；衝突時由客戶端依 base／mine／theirs 合併。
3. **CRDT 或操作日誌**：可精細合併，但需要為分割樹定義操作語意與壓縮策略，成本與風險遠高於目前需求。

## Decision
採用選項 2。

1. **Daemon 端（`wells-core::layout_store`）**：新增 `layout.get`、`layout.update {base_revision, document}`、`layout.watch {since_revision, timeout_ms}`。文件對 daemon 是不透明 JSON 物件；`base_revision` 不等於目前修訂號時回傳 `-32007 LayoutConflict`，`data` 帶目前的 `{revision, document}`。寫入以 `write_json_atomic` 原子落盤於 `<state_dir>/layout/shared-layout.json`，daemon 重啟後保留；檔案損毀時改名為 `*.corrupt-<ms>` 保留原始位元組並從空白開始，不刪除。
2. **變更通知用 long-poll 而非 `DaemonEvent`**：`DaemonEvent` 的每個變體都綁定 `session_id()`，且被 session 稽核紀錄、通知與 supervision 逐一 match；加入與 session 無關的版面事件會破壞這個不變式。`layout.watch` 在獨立連線上等待修訂號變化（預設 25 秒、上限 60 秒），不影響既有事件串流。
3. **共享與本地狀態分離（`wells-app::shared_layout`）**：共享文件 `{"schema_version": 1, "spaces": [...]}` 只含 Space 的 `id/name/machine/default_cwd` 與分頁的 `id/title/pinned/root`（含窗格與 session 綁定）。目前 Space、各 Space 的目前分頁、`focused_pane`、`zoomed_pane`、側欄、Inspector、篩選與字級都留在本地 `layout.json`。套用遠端文件時，若原本的焦點窗格、縮放窗格、目前分頁或 Space 仍存在就保留，否則退回第一個窗格／原索引夾限。
4. **不衝突的 id（`wells-app::layout_ids`）**：每個客戶端啟動時取隨機非零 20-bit tag，新配發的 pane、tab 與 Space id 為 `(tag << 32) | counter`（上限低於 2^52，JSON 數字可精確表示）。tag 0 即舊有單一客戶端命名空間，既有的小 id 全部維持有效；`normalize` 只依自己 tag 的 id 推算下一個 counter。
5. **三方合併（`wells-app::layout_merge`，純函式）**：以 Space 與分頁為單位比較 base／mine／theirs。
   - 雙方新增的 Space、分頁都保留；我新增的分頁插在原本的前一個分頁之後。
   - 我刪除的項目只在對方未改動時生效；對方刪除的項目只在我未改動時生效。
   - 名稱、資料夾、釘選與分割樹逐欄位合併，同一欄位雙方都改時以對方為準。
   - 只有我改了順序、對方沒有時才套用我的排序。
   - 被兩邊移到不同 Space 的分頁只保留一份。
   - **不遺失 session**：我掛載、合併結果中不存在、且不是對方刻意移除（base 有、theirs 沒有）的 session，會放進原 Space 的新分頁；原 Space 已被刪除時重建該 Space。
   - base 未知（啟動後第一次接觸已存在的文件）時採用對方版面，只額外保留我這邊含 session 的 Space 與分頁。
6. **同步流程（`wells-app::layout_sync`、`layout_sync_worker`）**：背景執行緒維持一條 RPC 連線與一條 watch 連線。連線（含重連）時先 `layout.get`；daemon 沒有文件時以本地 `layout.json` 播種；有文件時與上次同步的 base 合併，結果與對方不同才帶新修訂號推送。本地變更每 100 ms 比對一次共享部分，有差異才推送。同一客戶端連續推送時，若中間沒有其他人寫入，worker 自動接續自己的修訂號，避免自我衝突。斷線期間的編輯留在本地，重連後經三方合併推送。連到不支援 `layout.*` 的舊 daemon 時只提示一次、每 30 秒重試，版面維持本地模式；相同錯誤訊息不重複顯示。
7. **版本遷移**：daemon 中的文件一律經既有 `WorkspaceLayout` 反序列化與 `normalize`，因此 v1（`pane_mode`）、v3（頂層 `tabs`）與 v4 形狀都能讀入，下一次推送即升級為 `schema_version: 1`。未知的頂層欄位原樣保留。`schema_version` 大於本版時進入唯讀，不覆寫較新客戶端的文件並在狀態列提示更新。
8. **範圍**：硬性需求是「兩個客戶端（兩個 App 程序或兩條 `AppBackend` 連線）共享一份版面」。App 內的多視窗（New Window）未在本 ADR 實作，日後每個視窗各自持有一個 `LayoutSync` 即可沿用同一機制。

## Consequences
- **Positive**：同一台 daemon 的所有客戶端看到相同的 Space、分頁與分割；焦點與縮放互不干擾；並行編輯、斷線重連、daemon 重啟與舊版文件都不會遺失分頁或掛載中的 session。
- **Trade-offs / Risks**：
  - 雙方同時修改同一分頁的分割樹時以對方為準，我的分割形狀會被捨棄，只保證其中的 session 被移到新分頁。
  - 合併粒度是 Space／分頁欄位，不是個別窗格；同一分頁內兩邊各自的分割不會自動拼成一棵樹。
  - 第二個客戶端首次連線前，自動把 session 掛到唯一空窗格的行為會等到第一次同步完成，避免啟動時產生多餘分頁。
  - 共享文件只在頂層保留未知欄位；Space／分頁層級的未知欄位依賴 `schema_version` 唯讀保護。
- **Verification**：
  - Unit tests：`layout_store`（修訂衝突、非物件拒絕、重開保留、損毀檔隔離、watch 喚醒與逾時）、`layout_ids`（命名空間不相交、舊 id 保留、兩個 tag 交錯配發不碰撞）、`shared_layout`（擷取不含本地狀態、文件往返與未知欄位、焦點／縮放／目前分頁保留與退回、v1／v3 遷移、缺 `focused_pane` 容忍、非物件／新版／格式錯誤拒絕）、`layout_merge`（16 種情境，含同分頁衝突重新安置 session、雙方移動同一分頁、base 未知）、`layout_sync_worker`（自我修訂接續規則）、OpenRPC schema 列出三個方法與 `LayoutConflict`。
  - `TestSandbox` 整合測試（`crates/wells-app/tests/shared_layout_sync.rs`）：兩個客戶端並行新增分頁與分割皆保留、焦點與目前分頁各自獨立、pane id 無碰撞、文件不含 `focused_pane`；daemon 停止後離線編輯、重啟後修訂號與文件保留、兩端重連後所有編輯合併；舊版 v3 文件遷移並升級為 `schema_version: 1`；`schema_version: 99` 文件不被舊客戶端覆寫。
