# ADR-0034: 可自訂版面：具名停駐區、內建版面副本與熱載入（F47）

- **Status**: Accepted
- **Date**: 2026-12-19
- **Related Features**: `F47`（建立在 `F34` 偏好設定、`F33`／ADR-0019 動作註冊表、`F40`／ADR-0030、`F41`／ADR-0031 之上；為 `F48`、`F49` 的基礎）

## Context
目前 App 的版面是寫死的：左側 Teams 側欄（固定 252 px）、右側 Agent Inspector（固定 320 px）、終端下方的 Quick Reply。`layout.json` 只記錄 `sidebar_visible`、`inspector_open`、`compact_mode` 三個開關，`sidebar_width` 欄位存在卻沒有被繪製使用。F47 要求：

- 提供內建版面，可複製、顯示／隱藏面板、調整大小、切換與重設。
- 使用者副本各自保存；熱載入時遇到無效檔案要保留上一個可用版本。
- F48（擴充面板與權限）與 F49（空間樹、Agent 清單、Git 變更、工作輸出、通知收件匣）之後要把新面板放進同一套版面，不能每加一個面板就改檔案格式。

審查既有決策後的限制：

1. ADR-0030 把狀態分成「共享文件」（Space／分頁／分割樹）與「本地 `layout.json`」（焦點、側欄、Inspector）。版面配置是每個客戶端自己的視覺偏好，不能進入 daemon 共享文件，否則一個視窗切版面會拉動另一個視窗。
2. F34 的偏好設定（`preferences.json`）原則是：損毀檔案不覆寫、以安全值載入並顯示警告、原子寫入（暫存檔＋rename）。偏好設定本身沒有熱載入；版面需要新增。
3. ADR-0019／ADR-0031：所有可執行動作都在 `ActionRegistry` 中，Command Palette 與 `wells desktop run` 共用；新功能應以動作 id 暴露，而不是另開 CLI 子命令。

## Options Considered
1. **把版面欄位塞進 `layout.json`／`preferences.json`**：改動最小，但只能有一份配置，無法「複製內建版面」或並存多個版面；檔案損毀會連帶影響其他設定。
2. **每個版面一個 JSON 檔、以具名停駐區（dock slot）存放面板 id 清單**：內建版面在程式碼中、唯讀；使用者副本放在獨立資料夾，各自一檔；面板以字串 id 參照，未知 id 保留但不繪製。
3. **任意樹狀版面（類 IDE 的可拆分停駐樹）**：彈性最高，但拖放、序列化與合併的成本遠超目前三個停駐區的需求，F49 的面板也都是側欄／底部型。

## Decision
採用選項 2。

1. **模型（`wells-app::layout_profiles::model`）**：版面 = `{version, name, based_on?, docks: {left, right, bottom}}`；每個停駐區 = `{visible, size, panels: [panel id…]}`。`size` 對左右停駐區是寬度、對底部是高度，分別限制在 180–480、240–640、80–480 px，超出範圍時夾限並記錄提示（不視為錯誤）。頂層、`docks` 與停駐區層級的未知欄位以 `flatten` 原樣保留並寫回。缺少的停駐區或欄位以 `based_on` 指向的內建版面（預設 `Default`）補齊。
2. **錯誤與提示的界線**：以下是錯誤（整個檔案不採用）：JSON 語法或型別錯誤、名稱空白／超過 64 字／含控制字元、`version` 為 0 或大於目前版本（提示「由較新的 Wells 寫入」）、面板 id 不合法、同一面板出現兩次、已知面板放在不允許的停駐區。以下只是提示：尺寸被夾限、未知面板 id（保留在檔案中，繪製時略過，供 F48 擴充或較新版本使用）。
3. **面板註冊表（`layout_profiles::panels`）**：`PanelRegistry` 內建 `teams`（左）、`inspector`（右）、`quick_reply`（下），每個面板宣告允許的停駐區。`LayoutProfiles::register_panel` 在執行期註冊新面板並重新驗證所有使用者檔案；id 只允許英數與 `_ - . :`，讓擴充可用 `ext:<name>` 命名空間。
4. **內建版面（`layout_profiles::builtin`）**：`Default`（左 252、右隱藏 320、下 Quick Reply）、`Focus`（左右皆隱藏但保留面板，⌘B 仍可叫出側欄）、`Review`（左右皆顯示，右 440）。內建版面唯讀；名稱不分大小寫保留，使用者檔案若使用內建名稱或與其他檔案同名，以檔名排序先到者為準，其餘標示衝突且不載入。
5. **使用者副本（`layout_profiles::store`）**：存放於 `~/.config/wells/layouts/<slug>.json`，可用 `WELLS_LAYOUTS_DIR` 覆寫（與 `WELLS_TEMPLATES_DIR` 一致）。檔名由名稱轉成小寫 ASCII slug（非 ASCII 名稱退為 `layout`），與既有檔案衝突時加 `-2`、`-3`…。寫入一律原子（同目錄暫存檔＋rename）；超過 256 KiB 的檔案拒絕讀取；以 `.` 開頭或非 `.json` 的檔案忽略。副本記錄 `based_on`，各檔互不影響。
6. **編輯內建版面時自動複製**：拖曳停駐區邊緣、`layout.resize`、`layout.toggle_panel` 作用在內建版面時，先建立「<名稱> Copy」（重名則加序號）並切換過去，再套用修改，狀態列說明已建立副本。選擇自動複製而非拒絕，是因為拖曳是直接操作，拒絕會讓拖曳看似失效。
7. **可見度的兩層語意**：版面的 `visible` 是「套用此版面時的初始狀態」；⌘B、Inspector 按鈕與設定中的開關仍只改本地 `layout.json` 的 `sidebar_visible`／`inspector_open`（ADR-0030 的本地狀態），屬於暫時覆寫，不寫入版面檔。切換、重設、熱載入到新內容時才把版面的 `visible` 套用到本地狀態。停駐區沒有對應面板時（例如移除 `teams`），⌘B 不會顯示空側欄，而是在狀態列提示使用 `layout.toggle_panel panel=teams`。目前作用中的版面名稱存於 `layout.json` 的 `layout_profile`（本地欄位，不進共享文件）；找不到時退回 `Default` 並警告。
8. **重設與刪除**：`layout.reset` 對使用者副本把停駐區還原為 `based_on` 的內建版面（保留名稱、`based_on` 與未知欄位）；對內建版面則重新套用其可見度。`layout.delete name=…` 只能刪使用者副本，刪除作用中的版面時切回其來源內建版面。
9. **熱載入（`ui/layout_docks.rs`）**：App 每秒在背景執行緒掃描資料夾（讀取內容並與上次比較，不依賴 mtime），主執行緒套用差異：
   - 內容不變不做事；同一個讀取錯誤不重複提示。
   - 解析失敗時保留記憶體中上一個可用版本，並在狀態列與 `wells desktop diagnose`（來源 `layouts`）顯示「… (keeping the last good version)」；從未成功載入的新檔案只列警告。
   - 損毀的作用中檔案不會被拖曳、調整或面板切換覆寫（拒絕並提示修正檔案或執行 `layout.reset`）；`layout.reset` 是明確要求，允許覆寫，與 F34「使用者按下 Save 才覆寫」一致。
   - 作用中的檔案被刪除時切回 `Default`；修正為有效內容時立即套用。
10. **動作（`ActionRegistry`，Workspace 情境，無預設快捷鍵）**：`layout.switch {name?}`（未指定時循環到下一個）、`layout.duplicate {name?}`、`layout.reset`、`layout.toggle_panel {panel, dock?}`（已在該停駐區則隱藏，否則顯示或移動並讓停駐區可見）、`layout.resize {dock, size}`、`layout.delete {name}`。新增參數型別 `dock`（left／right／bottom）與 `px`（1–4096）。CLI 執行失敗回 `-32026 ActionFailed` 並帶 `layout.<id>: <原因>`。Command Palette 執行需要參數的動作（toggle_panel、resize、delete）時開啟 設定 › Workspace › Layout。`wells desktop state` 新增 `layout` 欄位。
11. **UI**：左右停駐區旁各有 4 px 拖曳把手（`dock-resize-left`／`dock-resize-right`），拖曳中只改記憶體，放開時才寫檔。設定 › Workspace 新增 Layout 區塊：版面清單（點選切換，內建／問題標記）、Duplicate／Reset／Delete／Reload files、各面板的顯示切換、目前尺寸與資料夾、警告。

## Consequences
- **Positive**：使用者可以保存多個獨立版面並以 CLI、Palette、設定或直接編輯 JSON 切換；壞掉的檔案不會讓畫面跳掉或被覆寫；F48／F49 只需註冊面板 id 與允許的停駐區、在繪製時依 `dock_holds` 決定是否繪製，不需改檔案格式。
- **Trade-offs / Risks**：
  - ⌘B 等暫時覆寫不寫入版面檔，重新切換版面會回到版面的初始可見度；這是刻意的，但使用者可能預期 ⌘B 被記住在版面中（目前仍記在 `layout.json`，重啟後保留）。
  - 目前每個內建面板只允許一個停駐區，停駐區內多面板的堆疊順序已保存但尚未在繪製中出現差異；底部 `size` 保留給 F49 的可伸縮面板，Quick Reply 維持固定高度。
  - 每秒輪詢讀取整個資料夾；版面檔很小且上限 256 KiB，成本可忽略，但不是事件驅動。
  - 精簡模式（compact）仍把側欄固定為 220 px。
- **Verification**：
  - Unit tests（`wells-app::layout_profiles::tests`，16 項）：內建版面、缺欄位由來源補齊與夾限、未知面板與欄位往返、9 種結構錯誤訊息、slug 與檔名衝突、`WELLS_LAYOUTS_DIR` 解析、副本互相獨立、編輯內建自動複製與重設、面板與停駐區驗證失敗不建立副本、循環切換與找不到的版面、熱載入保留上版且不覆寫損毀檔、新檔錯誤與名稱衝突、刪除與退回來源、無資料夾時寫入失敗、執行期註冊面板、動作參數對應；`desktop_actions` 新增 `dock`／`px` 參數驗證。
  - GPUI headless（`wells-app/src/ui/layout_tests.rs`，5 項）：切換 Focus／Review 後側欄、Inspector（寬 440）與 Quick Reply 的繪製變化與 `layout.json` 記錄；拖曳左右邊緣調整寬度、寫入 `default-copy.json` 並在新視窗（重啟）後保留；面板切換、損毀檔保留上版、診斷列出、拒絕覆寫、修正後立即套用；Palette 無參數執行與設定區塊點選切換／複製；移除 Teams 面板後 ⌘B 的提示。
  - `TestSandbox` 跨程序（`wells-cli/tests/layouts_cli.rs`，2 項）：真實 `DesktopControlServer` 搭配使用真實 `LayoutProfiles` 的視窗，以 `wells desktop run layout.switch -p name=Focus`、`layout.resize`（自動複製）、`layout.reset`、錯誤代碼與參數驗證、`actions` 清單；以及檔案改為無效 JSON 後 `state` 仍為上版、`diagnose` 顯示警告、編輯被拒且檔案內容不變，改回有效內容後立即生效。
