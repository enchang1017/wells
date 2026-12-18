> `⌘W` 的 detach 行為已由 [ADR-0028](./ADR-0028-close-terminates-sessions.md) 取代：關閉窗格／分頁會終止其 session。

# ADR-0013: `wells-app` 遞迴二元分割樹（Recursive Split Tree）與原生分頁（Tabs）

- **Status**: Accepted
- **Date**: 2026-12-12
- **Related Features**: `F21`
- **Supersedes (partially)**: ADR-0006 Decision 4, ADR-0012 Decision 3 (`Single / Split / Grid 2x2` fixed pane modes)

## Context
在 F13 與 F20 中，`wells-app` 採用了固定上限 4 格的 `PaneMode::{Single, Split, Grid}` 模式切換器。實機體驗顯示這種固定模式不符合 macOS 終端機開發者（Ghostty / iTerm2 / Warp / WezTerm）的肌肉記憶：
- 使用者預期 **`⌘D`** 在當前分頁內把焦點窗格**向右分割**並立刻開出新的終端窗格（可無限層巢狀切割，如左邊 1 格、右邊再上下切 2 格），**`⌘⇧D`** 向下分割，而不是去點固定 `Single | Split | Grid 2x2` 切換鈕。
- 使用者預期 **`⌘T`** 開新分頁、**`⌘1`–`⌘9`** 切換分頁、**`⌘W`** 關閉目前分割窗格（最後一格則關該分頁；僅 detach 畫面、不殺死背景 `wells` session；`⌘⇧W` 才結束該 session 並關窗格）。
- 使用者預期 **`⌘[` / `⌘]`** 與 **`⌘⌥方向鍵`** 切換分割窗格焦點，且分割線可拖曳調整比例。

## Decision
1. **遞迴二元分割樹與 Tabs 資料模型（`crates/wells-app/src/layout.rs`）**：
   - 定義：
     - `PaneId(u64)`（單調遞增 ID，不再受限於固定陣列 `[_; 4]`）
     - `SplitAxis::{Horizontal, Vertical}`（`Horizontal` = 左右並排分割 `⌘D`；`Vertical` = 上下堆疊分割 `⌘⇧D`）
     - `SplitNode::Leaf { pane_id: PaneId, session_id: Option<String> }`
     - `SplitNode::Split { axis: SplitAxis, ratio: f32, first: Box<SplitNode>, second: Box<SplitNode> }`（`ratio` 限制在 `[0.15, 0.85]`）
     - `WorkspaceTab { id: u64, title: Option<String>, root: SplitNode, focused_pane: PaneId }`
   - `WorkspaceLayout` 改為持有 `tabs: Vec<WorkspaceTab>`、`active_tab: usize`、`next_tab_id`、`next_pane_id`，保留既有 `filter`, `active_team_tab`, `inspector_open` 與 `#[serde(flatten)] extra` 未知欄位。
   - **向後相容遷移**：載入舊版 F13/F20 `layout.json`（含 `pane_mode` / `pane_sessions` / `split` / `split_enabled`）時，自動轉成對應的初始 `WorkspaceTab` + `SplitNode` 樹，絕不遺失既有 session 綁定或覆寫損毀檔案。
2. **動態多窗格 Backend 與 UI 狀態（`crates/wells-app/src/backend.rs`, `state.rs`, `ui.rs`）**：
   - `BackendCommand` 與 `BackendEvent` 的 pane 識別從 `usize` 改為 `PaneId`（或對應 `u64`），`AppBackend` 與 `WellsAppView` 使用 `HashMap<PaneId, ...>` 管理任意數量的活躍 attach stream、`TerminalGrid`、`ScrollHandle`、selection 與 measured size。
   - 支援「分割並自動開新 shell」：`split_focused_pane(axis)` 建立新 `PaneId` 葉節點、聚焦到新窗格，並透過 `BackendCommand::SpawnIntoPane { pane_id, cwd, cols, rows }` 繼承原焦點窗格的 `cwd` 自動 spawn 預設 `$SHELL` 並直接 attach 到該新窗格！
   - `new_tab()` 同理建立新 `WorkspaceTab` 並透過 `SpawnIntoPane` 在原 `cwd` 自動開出新 shell。
   - 關閉窗格（`⌘W`）：
     - 若目前 Tab 有 > 1 個窗格：從 `SplitNode` 移除該葉節點並把兄弟節點提升取代父節點，detach 該 `PaneId`（**保留背景 session 存活**），焦點切回相鄰窗格。
     - 若為該 Tab 最後 1 個窗格且共有 > 1 個 Tab：關閉該 Tab 並切到相鄰 Tab。
     - 若為最後 1 個 Tab 的最後 1 個窗格：關閉視窗（`window.remove_window()`），背景 daemon 與所有 sessions 繼續運行。
   - 強制關閉（`⌘⇧W`）：先對該窗格 session 送出 `Kill` 再關閉該窗格。
3. **工具列與分頁列精簡**：
   - **完全移除** 頂部 `Single | Split | Grid 2x2` 固定模式切換鈕，改放精簡的原生終端動作鈕（`Split ⌘D` / `Split ↓ ⇧⌘D` + `Inspector ⌘I` + `History ⌘H` + `+ New ⌘N`）。
   - 分頁列（Tab Bar）整合原生 Workspace Tabs（含 `+` 開新分頁、`×` 關閉分頁、Needs You 紅點提醒與活躍 session 標題）與 Team Filter 切換，且每個分割節點間提供可拖曳調整比例的 divider handle（雙擊 divider 重設 50/50）。

## Consequences
- **Positive**: `wells-app` 終於擁有與 Ghostty / iTerm2 / Warp 一致的原生分頁與無限巢狀分割體驗，同時保有 `wells` 獨有的背景常駐 daemon、跨 Agent Team 與 Needs You 能力。
- **Trade-offs / Risks**: 動態 `HashMap<PaneId, ...>` 必須在窗格關閉或 Tab 關閉時確實送出 `DetachPane` 並清理所有關聯 state（scroll handle、selection、wheel accumulator、measured size），避免殘留背景 attach task。
- **Verification**:
  - Unit tests：`SplitNode` 遞迴分割、嵌套 3+ 層、關閉葉節點提升兄弟節點、焦點循環與方向導覽、比例夾限與雙擊重設、`WorkspaceTab` CRUD、舊版 F13/F20 `layout.json` 無痛升級遷移。
  - Integration tests（`TestSandbox`）：`SpawnIntoPane` 在真實 daemon 繼承 `cwd` 自動 spawn 並 attach 到新分割窗格、關閉窗格 detach 不殺 session、多窗格並發收發輸出與零孤兒清理。
