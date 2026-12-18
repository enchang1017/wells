# ADR-0028: 關閉即終止 session，移除背景預覽與收納（取代 ADR-0013 的 ⌘W detach、撤除 F29）

- **Status**: Accepted
- **Date**: 2026-12-18
- **Related Features**: `F21`, `F28`, `F29`, `F30`

## Context
ADR-0013 規定 `⌘W` 只 detach 畫面、不終止 daemon session；F28 加入 Park Tab，F29 再加入「Background & Parked」側欄、Peek 面板與 Park Session。實際使用結果：

- 使用者按 `⌘W` 預期是結束工作，session 卻持續存活，全部堆進側欄背景區。
- 沒有名稱與 address 的 session 只能顯示 8 碼 session ID，無法辨識，也沒有明確的清理入口。
- 已結束的 session 也留在列表中，背景區很快變成無意義的雜訊。
- 已有 History（`⌘Y`）可搜尋並恢復過去的 session 與團隊，背景區的「之後再回來」用途與其重疊。

## Options Considered
1. **保留 detach，只改善背景區（過濾已結束、顯示 cwd）**：改動小，但 `⌘W` 不殺程序的預期落差仍在，孤兒 session 仍會累積。
2. **`⌘W` 終止 session，移除背景區、Peek、Park**：行為與一般終端一致，狀態模型更簡單；失去「保留畫面外工作」能力，改由 History 承接。

## Decision
採用選項 2。

1. **關閉即終止**：`⌘W` / 窗格 `×` 關閉窗格並終止其 session；`⌘⇧W` / 分頁 `×` 關閉分頁並終止分頁內所有 session。僅在沒有其他窗格仍顯示同一 session 時才送出 `Kill`。釘選分頁仍受保護，不關閉也不終止。
2. **最後一個窗格**：若有 session，終止並保留空窗格；若窗格已空，關閉視窗。
3. **移除功能**：側欄 Background & Parked、Peek 面板、Park Session、Park Tab／Restore Parked Tab、`⌘⌥W` Kill Pane（已與 `⌘W` 重複）。`layout.json` 中舊的 `parked_tabs` 與 `parked_session_ids` 在載入時丟棄。
4. **保留終端內 address 跳轉**：`t<n>`／`<machine>:t<n>` 指向已掛載的 session 時聚焦該窗格，未掛載時開新分頁，不再開 Peek。Agent 導航（Prev／Next、通知跳轉）對未掛載的 session（含子代理）一律掛載到工作區。
5. **CLI、團隊與 daemon 行為不變**：`wells run`、團隊 Worker 等沒有窗格的 session 不受影響，仍顯示在團隊樹中。

## Consequences
- **Positive**：`⌘W` 符合一般終端的預期；不再累積孤兒 session；移除約三千行 UI 與狀態程式碼。
- **Trade-offs / Risks**：誤按 `⌘W` 會終止正在執行的工作。需要長時間執行的工作改用釘選分頁，或在 History 中恢復。
- **Verification**：GUI regression 驗證 `⌘W` 分割窗格送出 `Kill`、`⌘⇧W` 終止分頁內 session、釘選分頁不終止；address 跳轉開新分頁；舊 `layout.json` 的 parked 欄位可正常載入並丟棄。
