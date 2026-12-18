# ADR-0029: Space 綁定資料夾，側欄只列該資料夾的 Team（修訂 ADR-0017）

- **Status**: Accepted
- **Date**: 2026-12-19
- **Related Features**: `F27`

## Context
ADR-0017 讓 Space 與 Team 完全正交：側欄 Teams 永遠列出全部 Team，Space 的 `default_cwd` 可選且不影響任何顯示。實際使用時切換 Space 側欄毫無變化，Space 失去意義；Space 區塊常駐「Rename ↑ ↓ ×」操作列，只有一個 Space 時仍佔三列且多數按鈕不可用；Team 底下再重複顯示完整路徑。

## Decision
1. **Space = 一個資料夾（專案）**：新建 Space 以資料夾為第一欄（展開 `~`、canonicalize，不存在即拒絕），名稱可留空，預設為資料夾名。遠端 machine 的 Space 不驗證本機路徑。
2. **側欄依 Space 篩選**（`ui/space_scope.rs::teams_in_space`）：
   - Space 有資料夾時，列出 `cwd` 位於該資料夾（含子資料夾）的 Team，以及任何成員目前掛在此 Space 分頁中的 Team。
   - Standalone session 依自身 `cwd` 或是否掛在此 Space 篩選。
   - 沒有資料夾的 Space（顯示為 `All`）顯示全部，作為總覽。
   - ⌘P、Agents 面板與 attention 導航仍跨 Space 全域運作。
3. **自動命名**：`WorkspaceSpace.name` 只存自訂名稱，空字串代表自動；`display_name()` 依序取自訂名稱、資料夾最後一層、`All`（無資料夾的 Space）。改名時清空即回到自動名稱。舊 `layout.json` 中沒有資料夾、名為 `Default` 的 Space 載入時清成自動，因此顯示為 `All`，不再出現 `Default`。
4. **一個 Space 可有多個 Team**：不強制一對一，同一 repo 可同時存在多組任務。
5. **版面**：Space 放在頂端分頁列最左側，每個 Space 一顆標籤（顯示名稱，tooltip 顯示資料夾），後接 `+` 新增與分隔線，再來才是該 Space 的終端分頁。點擊切換、雙擊改名、拖曳排序，目前 Space 在多於一個時帶 `×` 可關閉。左側側欄只放 Teams，不再放 Space。Team 路徑與 Space 資料夾相同時不再重複顯示；沒有可見成員的 Standalone 群組不顯示標題。
6. Teams 標題列的「Open Folder」改為「+ Agent」，launcher 預設使用目前 Space 的資料夾。

## Consequences
- **Positive**: 切換 Space 即切換專案脈絡；側欄只剩與目前專案相關的 Team；常駐操作列消失。
- **Trade-offs**: 不在任何 Space 資料夾、也未掛載的 session 只會出現在無資料夾的 Space、⌘P 與 History；關閉 Space 後其 session 可能從其他資料夾 Space 的側欄消失（仍在執行）。
- **Verification**: `space_scope` 單元測試（路徑包含、`~` 縮寫、資料夾解析）、`team_model` 篩選測試、GUI 回歸測試覆蓋頂端 Space 標籤、資料夾驗證、雙擊改名、拖曳排序、關閉與側欄篩選。

## Amendment（2026-12-19）：Team 自動關閉與精簡操作
- **最後一個成員結束即關閉 Team**：App 觀察到某 Team 在 daemon 中的成員全部結束（含 ⌘W 關閉後終止），即呼叫 `TeamStore::archive_team` 封存。封存的 Team 不再出現在側欄、launcher 與 `wells team ls`，仍可從 History 復活；`add_member`、`replace_member`（加入、復活）會自動解除封存。側欄另外隱藏沒有任何執行中成員的 Team（例如建立後從未成功啟動的空 Team），但不封存它，以免與正在啟動的 launcher 競爭。
- **Dashboard / Workflow 分段按鈕**：Team 標題縮成一行（▾ 收合、名稱、灰色路徑、`+`），下方是一條「圖示＋文字」的 Dashboard | Workflow 分段按鈕，目前檢視高亮；點 Team 名稱直接開 Dashboard。只放圖示太不顯眼，主打功能需要文字標示。
- **Agents 計數**：平常顯示執行中 agent 數，有待回覆或背景完成未讀時改顯示該數量並上色，tooltip 說明；原本只計待處理數，平時顯示 0 會被誤解為沒有 agent。
- **Inspector 精簡**：只保留身分（圖示、名稱、狀態、`agent · 角色 · team`、可點擊複製的短 ID）、有 vendor 對話 hash 時才出現的 Resume 指令、Workspace（縮寫路徑、worktree、git 分支與變更）、依狀態而定的動作（執行中：Kill／Make Lead／Add to Team；已結束：Revive／Remove）與預設收合的 Activity。移除重複的 session ID、重複的執行檔路徑與 "No vendor session hash bound yet" 等內部用語。
- **頂端右側只留 Inspector 圖示**：移除 `+` 新分頁、Split Right、Split Down 按鈕；對應功能保留在 ⌘T、⌘D、⌘⇧D 與 ⌘⇧P 動作面板。
