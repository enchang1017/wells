# ADR-0050: ⌘P 工具彈出視窗與釘選成分頁的工具（取代 Git 整頁與 Git Changes 面板）

- **Status**: Accepted
- **Date**: 2026-12-22
- **Related Features**: `F73`（修訂 F49、F52、F56、F66、F67 的入口）

## Context
使用者的需求：「git 要跟著 Space 走或是跟著 Team 走，然後可以用 ⌘P 打開，開出 popup，想要變成 page 就貼進去」。

目前每個工具的入口各不相同：
- Git：⌘⇧G 或右上角按鈕切到整頁 `Surface::Git`，蓋掉整個終端區；另外還有停駐區的小面板「Git Changes」（`git`）。
- Jira：⌘⇧J 開置中 modal（`issues-overlay`）。
- Dev Tools：⌘⇧K 開近乎全螢幕的 overlay（`devtools-overlay`）。
- History：⌘Y 開右側抽屜。
- Inbox（通知）：只在停駐區面板裡。

⌘P（Quick Go To）只能跳到 Space、Team、分頁與 agent，找不到工具。使用者想要的是同一個模式：先浮出來看，要常駐就釘成分頁。

釘成分頁代表 `layout.json` 的分頁要能存「這是一個工具」，這是持久化格式的變更；`layout.json` 也會被多個 client 透過 layout sync 共用，舊版本必須讀得進新檔，新版本也必須讀得進舊檔。

## Options Considered
1. **維持各自的入口，只在 ⌘P 加捷徑**：改動最小，但入口仍然四種樣子，Git 仍有整頁與小面板兩套。
2. **工具做成停駐區面板**：可以常駐，但停駐區窄，Git graph 與 Dev Tools 放不下；也沒有「先看一眼」的浮動模式。
3. **統一的浮動視窗＋釘成分頁**（採用）：所有工具同一個外框；Esc 關閉；右上角釘選按鈕把它變成頂部分頁列的一個分頁，可以切換、可以關閉。

## Decision
1. **工具種類**：`ToolKind = git | jira | dev_tools | history | inbox`（`crates/wells-app/src/tool_tab.rs`），每種有固定的標題、圖示字元與穩定 id。
2. **⌘P 新增 Tools 區段**：查詢為空時，結果最前面列出所有工具（badge `Tool`）；有查詢時依名稱與別名比對（例如 `jira`、`issues`、`kube`、`notifications`）。選取後開啟該工具。
3. **浮動視窗**：`WellsAppView.tool_popup: Option<ToolKind>`，畫在工作區上方（元素 id `tool-popup`，標題 `tool-popup-title`，釘選 `tool-popup-pin`，關閉 `tool-popup-close`）。Esc 在工具本身沒有要處理的 Esc（例如 Git 的選單、對話框、搜尋）時關閉視窗。開啟其他 overlay（設定、⌘P 等）會先關閉它。
4. **釘選成分頁**：`WorkspaceTab` 新增 `tool: Option<ToolKind>`。釘選時若目前 Space 已有同種工具分頁就切過去，否則在目前 Space 新增一個分頁（內部仍有一個空的 leaf pane，以維持「每個分頁一棵分割樹」的既有不變式），並關閉浮動視窗。工具分頁的分頁標籤顯示工具名稱（`tool-tab-<kind>`），內容區畫工具本身，不畫終端。工具分頁可以關閉；若它是 Space 裡唯一的分頁，關閉時改成空的終端分頁，不關視窗。工具分頁上有「Unpin」（`tool-tab-unpin`）把它變回浮動視窗。
5. **既有快捷鍵保留**：⌘⇧G、⌘⇧J、⌘⇧K、⌘Y 與 `git.open_view`、`issues.open`、`devtools.open`、`history.open` 動作照舊可用，改為開啟工具：目前 Space 已有該工具的分頁就切過去，否則開浮動視窗。舊有程式路徑若直接設定工具的開啟旗標（例如 `wells desktop run devtools.open`），每次繪製前的同步步驟會把它轉成浮動視窗，所以不會再出現舊的 overlay 或抽屜。
6. **Git 只剩一種入口**：
   - 整頁 `Surface::Git` 不再成為目前畫面。Team 標頭的 Git 按鈕與 ⌘P 搜尋到的「Git · <team>」改為以該 Team 為脈絡開 Git 工具。
   - 停駐區的「Git Changes」面板退役：從內建面板註冊與 Review 版面移除；舊的 `layouts.json` 若仍列出 `git`，繪製時略過，不報錯。原本會聚焦該面板的動作（`review.show_diff`、在編輯器開啟後顯示變更）改為開 Git 工具並切到 Changes 模式。
   - 資料夾規則不變（ADR-0039／F66 的 `git_folder_target`）：有 Team 脈絡時用 Team（其聚焦成員的 worktree，否則 Team 資料夾），否則用 Space 資料夾。浮動視窗從 Team 開啟時記住該 Team；工具分頁沒有聚焦中的終端，因此跟著 Space 走。
   - `wells desktop` 的 selection 在 Git 工具顯示時仍回報 `surface: "git"`，CLI 使用者不受影響。
7. **持久化相容**：
   - 舊檔沒有 `tool` 欄位 → `serde(default)` 為 `None`，行為與以前完全相同。
   - `tool` 為 `None` 時不寫出欄位（`skip_serializing_if`），沒用工具分頁的使用者檔案內容不變。
   - 未知的工具名稱（未來版本新增的種類）不會讓整份 layout 讀取失敗，而是當成一般空分頁。
   - 舊版本讀到新檔時忽略 `tool`（`WorkspaceTab` 沒有 `deny_unknown_fields`），顯示為一個空的終端分頁。

## Consequences
- **Positive**: 每個工具同一個入口模式；Git 只剩一個畫面；⌘P 可以找到所有工具；工具可以像終端分頁一樣常駐與切換。
- **Trade-offs / Risks**:
  - 工具分頁內有一個看不見的空 pane；分割、縮放等終端操作在工具分頁上不作用於工具。以「工具分頁時不畫終端」與既有空 pane 不自動啟動 shell 的行為控制風險。
  - 工具內部仍用各自的開啟旗標處理鍵盤與文字輸入；以單一同步函式（顯示中的工具 ⇔ 旗標）維持一致，並以測試覆蓋。
  - 工具分頁沒有 Team 脈絡，Git 分頁跟著 Space 資料夾。
- **Verification**:
  - Unit：`ToolKind` 的解析與序列化、舊 `layout.json`（無 `tool`）可讀、未知種類降級為一般分頁、`None` 不寫出、釘選（新增／重用）、唯一分頁關閉時降級、解除釘選。
  - GUI（gpui 測試，TestSandbox，無外部程式）：⌘P 空查詢列出 Tools；選 Git 開出 `tool-popup`；Esc 關閉；`tool-popup-pin` 產生 `tool-tab-git` 分頁且切換分頁可回來；關閉工具分頁；⌘⇧G 開浮動視窗；舊的 Git Changes 面板不再出現在停駐區。
