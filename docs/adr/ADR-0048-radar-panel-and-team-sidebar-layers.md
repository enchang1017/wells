# ADR-0048: Radar 面板與分層的團隊側欄

- **Status**: Accepted
- **Date**: 2026-12-21
- **Related Features**: 建立在 `F30` 注意力追蹤、`F47`／ADR-0034 版面停駐區、`F49`／ADR-0036 內建面板之上；修訂 ADR-0036 的 `Default`／`Focus` 右側停駐區

## Context
使用者需要一個和 Inspector 分開的側邊面板，一眼看到有幾個 Team、每個 Team 底下有幾個 agent 在跑，並在有 agent 需要人（卡住要回覆、背景完成未看、出錯）時用藍色提示。團隊側欄同時太擠：Team 名稱、分支、路徑、`+` 與 Dashboard／Workflow／Git 切換全擠在側欄寬度內，看不出 Space → Team → Agent 的層級。

## Options Considered
1. **擴充既有 Agents 覆蓋層（⌘⇧A）**：是暫時的彈出清單，不能常駐。
2. **把摘要塞進 Inspector**：Inspector 描述單一 session，混入全域狀態會讓兩者都變擠。
3. **新內建面板 `radar`，資料完全由既有狀態推導**。

## Decision
採用選項 3。

1. **面板**：Radar 是**獨立的側欄**，不是停駐區裡疊放的面板。它固定在工作區右邊自成一欄（寬 300），開關狀態存在版面的 `radar_open`（預設關閉），與 Inspector 的開關互不影響；終端機、Dashboard、Workflow、Git 畫面都會顯示。`radar` 仍保留在面板註冊表裡，讓舊版面檔不會出現警告，但停駐區永遠不畫它；內建版面的右側停駐區只放 `inspector`。（2026-12-21 修訂：原本與 Inspector 疊在同一欄，使用者要求拆開。）
2. **資料**：`ui/radar_model.rs` 為純函式，從 `team_model::teams` 與 `AttentionTracker` 推導；不新增儲存。分類：`Blocked` → needs you、`Error` → error、`UnreadReason::BackgroundDone` → done（未看）、其餘為 working／idle／exited。需要關注＝needs you、error 或未看的 done。預設範圍是目前 Space（與側欄同一規則，但不排除只剩待看完成的 Team），可切換為 All Spaces。
3. **已讀**：點擊 Needs you 項目或 agent 晶片走既有的 `jump_to_session`，由 `mark_session_read` 清除未讀；不另建已讀狀態。
4. **動作**：新增 `panel.radar`（Toggle Radar，預設 ⌘⌥R；⌘⇧R 在測試與文件中被當作「未使用的自訂鍵」）：開關 Radar 側欄並寫入 `radar_open`。`layout.toggle_panel panel=radar` 與聚焦 `radar` 面板也都轉為開關這個側欄。頂列的 Radar 按鈕在側欄開啟時呈選取狀態；有需要關注的 agent 時帶藍點。側欄標題列有 ✕ 可關閉。
5. **顏色**：`ThemePalette` 新增 `accent_attention`（各主題一個藍色），用於提示外框與低成本脈動（GPUI `Animation`，`repeat_synced`、最多 12 fps，遵守 reduce motion）。
6. **側欄層級**：Team 列為群組標題（粗體名稱、單行灰色分支與路徑、hover 才明顯的 `+`），Agent 列縮排並有左側導引線、角色標籤與狀態點；Dashboard／Workflow／Git 切換移到 Team 視圖標題列；底部 Wells Skill 與 History 改為帶圖示的頁尾。

## Consequences
- 正面：不新增狀態或 IPC；Radar 與側欄、Agents 覆蓋層使用同一份注意力狀態，已讀一致。
- 代價：Radar 與 Inspector 同時開啟時占用兩欄寬度；Radar 側欄寬度固定，暫不支援拖曳調整。
- 側欄不再提供 Team 視圖切換；點 Team 名稱開啟 Dashboard，再於標題列切換。
