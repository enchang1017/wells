# ADR-0036: 內建面板、停駐區堆疊繪製與可定位的通知收件匣（F49）

- **Status**: Accepted
- **Date**: 2026-12-19
- **Related Features**: `F49`（建立在 `F47`／ADR-0034 版面停駐區、`F48`／ADR-0035 擴充面板、`F30` 注意力追蹤、`F41`／ADR-0031 桌面控制端點、`F44`／ADR-0033 遠端 Space 之上；為 `F51`、`F56`、`F57`、`F59` 的基礎）

## Context
F47 讓面板以 id 放進左／右／底部停駐區，F48 讓擴充提供面板；但目前只有 Teams、Inspector、Quick Reply 三個內建面板，停駐區內多個面板的順序雖已保存卻沒有被繪製（擴充面板是內建面板旁的另一欄）。F49 要提供：

- 空間樹、Agent 清單、Git 變更、工作輸出與可定位的通知面板。
- 大型倉庫、空目錄、無效目標、已讀狀態與面板生命週期都要可靠。

審查既有決策後的限制：

1. ADR-0034：面板只需在 `PanelRegistry` 註冊並宣告允許的停駐區，版面檔格式不變；未知 id 保留不繪製。內建面板不可被移除。
2. ADR-0035：擴充面板以 `ext:<name>.<panel>` 放入同一套停駐區，已在 ADR-0035 Consequences 中預留「F49 可在統一堆疊時調整」。
3. ADR-0030：版面與通知都是每個客戶端的本機狀態，不進 daemon 共享文件。
4. ADR-0031／ADR-0019：新功能以 `ActionRegistry` 動作暴露，Command Palette 與 `wells desktop run` 共用；`wells desktop state` 是自動化觀察 UI 的入口。
5. ADR-0033：遠端 session 以 `(machine, id)` 為鍵，遠端的 PTY 與檔案不在本機；本機不能對遠端路徑執行 `git`。
6. UI 執行緒不能做阻塞 I/O（既有 Inspector 的 git 摘要也在背景執行）。

## Options Considered
1. **每個面板獨立浮動視窗**：與停駐區模型無關，需要另一套位置與生命週期管理，也無法以版面檔切換。
2. **把新面板都塞進 Inspector 分頁**：不需改繪製，但使用者無法任意擺放，也與 F47 的「面板 id ＋ 停駐區」模型不一致。
3. **新面板註冊為內建面板 id，停駐區依清單順序堆疊繪製；資料模型放在無 GPUI 依賴的純模組，背景載入、主執行緒套用**。

## Decision
採用選項 3。

1. **面板 id 與允許停駐區（`layout_profiles::panels`）**：新增內建面板 `spaces`（左／右）、`agents`（左／右）、`git`（右／左／下）、`output`（下／右／左）、`inbox`（右／左／下），連同既有三個列於 `BUILTIN_PANEL_IDS`，不可 `unregister`。內建 `Review` 版面右側改為 `inspector, git, inbox`、底部改為 `quick_reply, output`（高 180）；`Default`、`Focus` 不變。使用者檔案只有缺少的停駐區會由來源內建版面補齊，既有檔案內容不被改寫。新增 `LayoutProfiles::show_dock`（編輯內建版面時同樣自動複製）。
2. **堆疊繪製（`ui/dock_stack.rs`）**：停駐區開啟時依 `panels` 順序繪製所有「可繪製」的面板（內建 id，或已批准擴充的 `ext:` 面板）。左右停駐區為一欄，每個面板平分高度；只有 Teams 或只有 Inspector 時維持原本的繪製（不加外框）。F49 面板有 28 px 標題列，點擊可收合（收合狀態只存在記憶體）；Inbox 標題列另有未讀數徽章、`Read all`、`Clear`。擴充面板沿用自己的標題列。左側停駐區第一個面板不是 Teams 時保留 43 px 標題列空間給視窗按鈕。底部停駐區中 Quick Reply 保持固定高度的輸入列，其他面板並排在一列、高度為停駐區 `size`（下限 80 px）。原本「擴充面板另起一欄」的繪製移除，改由同一路徑處理；⌘B 只要左側停駐區有任何可繪製面板就能切換。
3. **純模型（`wells-app::panels`）**：
   - `space_tree`：Space → 分頁 → 窗格，窗格標示 session 名稱與狀態（needs you／working／idle／exited）、焦點、綁定的 session 已不存在（`missing`）；遠端 Space 帶機器別名與連線狀態（無連線紀錄時為「not connected」）。
   - `agent_list`：本機與所有遠端機器的 session，排序為 needs you → working → idle → exited，同階段未讀優先、再依更新時間新到舊、名稱、id；篩選 All／Active（隱藏已結束）／Needs you。
   - `git_changes`：在背景執行 `git -C <dir> -c core.quotepath=off status --porcelain=v1 -z --branch --untracked-files=normal`（`GIT_OPTIONAL_LOCKS=0`），解析分支列（含「No commits yet」、分離 HEAD）、重新命名／複製的原路徑、未追蹤檔案。保護：5 秒期限（逾時 kill 並回報 `TimedOut`，不顯示部分結果）、最多列 500 個檔案並顯示「+N more」、stdout 最多保留 8 MiB（超過時持續讀完避免 git 阻塞，並標示「output capped」）。資料夾不存在、不是 git 倉庫（含空目錄）、git 未安裝、其他錯誤各有明確訊息。
   - `output_tail`：目標為釘選的 session，否則為焦點窗格的 session；只保留最後 200 行、每行最多 400 字、去掉結尾空行；session 已移除時為 `Gone`，遠端 session 顯示「在其窗格中查看」。
   - `inbox`／`inbox_store`：見第 5 點。
   - `target`：把通知目標（`session {id, machine?}`、`space {id}`、`panel {id}`、無目標）解析為可跳轉的位置或 `Gone("… is no longer available")`。
4. **背景載入與資料流（`ui/work_panels.rs`、`ui/builtin_panels.rs`）**：每次繪製前的 `tick_panels` 只做比較與排程：Git 面板可見時，目標資料夾改變或資料超過 5 秒才在 GPUI 背景執行緒啟動新的 `git status`，以 generation 丟棄過時結果；Output 面板可見時以新增的 `BackendCommand::ReadOutput`（daemon `session.read`，非同步）每秒最多讀一次，已結束的 session 只在成功讀取一次後停止。Git 目錄為焦點 session 的 worktree／cwd，否則為 Space 資料夾；遠端 Space 不執行 git，顯示說明。點擊 Git 檔案會把絕對路徑複製到剪貼簿（不開啟編輯器，留給 F56 的 IDE 跳轉）。
5. **通知收件匣**：
   - 來源：注意力提醒（`dispatch_attention_alert`：needs you、error、背景完成、背景結束）、輸入未送出（`note_input_dropped`）、各來源警告（daemon 版本、擴充、版面、偏好設定、快捷鍵；同一來源同一訊息只記一次）、daemon 斷線、狀態列中被分類為錯誤的訊息。
   - 模型：最新在前；同一 `dedupe_key` 的**未讀**項目會合併（計數 +1、更新內容與時間並移到最前），已讀項目不會被重新打開；文字移除控制字元並截斷到 500 字；上限 200 筆，超過時先淘汰最舊的已讀項目，沒有已讀項目才淘汰最舊的未讀項目。
   - 持久化：`<state>/inbox.json`（`{version: 1, next_id, entries}`），由專屬寫入執行緒以「同目錄暫存檔＋rename」原子寫入，最新快照優先、UI 執行緒只序列化。讀取上限 1 MiB；JSON 損毀、版本不符或過大時改名為 `inbox.json.corrupt`、以空收件匣啟動並記錄一筆警告（收件匣不是使用者手寫的檔案，因此與偏好設定「不覆寫」的原則不同，選擇保留備份後重建）。
   - 定位：點擊項目即標為已讀（同一目標的其他未讀項目一併標為已讀），然後：本機 session 走既有的通知跳轉（跨 Space 聚焦或掛載）、遠端 session 走 `open_remote_session`、Space 選取該 Space、面板走 `panel.focus`；目標已不存在時不跳轉，項目顯示紅色「no longer available」，狀態列說明原因。
6. **動作（`ActionRegistry`，Workspace 情境，無預設快捷鍵）**：`panel.focus {panel}`（面板不在版面中時加入預設停駐區、在隱藏的停駐區時顯示該停駐區，並展開）、`inbox.mark_all_read`、`inbox.clear`、`inbox.open_latest`（開啟最新的未讀項目，沒有時回 `-32026 ActionFailed`）。Palette 無參數執行 `panel.focus` 時開啟 設定 › Workspace › Layout。`wells desktop state` 新增 `inbox_unread`（文字輸出 `inbox      N unread`）；`layout.toggle_panel` 的參數說明列出新面板 id。
7. **除錯選擇器**：`dock-left|right|bottom`、`dock-panel-<id>`、`panel-collapse-<id>`、`space-node-<i>`、`tab-node-<space>-<tab>`、`pane-node-<pane>`、`agent-row-<key>`、`agent-output-<key>`、`agents-filter`、`git-summary`／`git-file-<i>`／`git-more`／`git-empty`、`output-body`／`output-empty`／`output-follow`、`inbox-entry-<id>`、`inbox-gone-<id>`、`inbox-badge`、`inbox-mark-all`、`inbox-clear`、`inbox-empty`。

## Consequences
- **Positive**：所有面板（內建、F49、擴充）共用同一條註冊、擺放與繪製路徑，F56／F57／F59 只需新增面板 id 與內容；大型倉庫不會卡住 UI，最壞情況是 5 秒後顯示逾時；通知在重新啟動後保留已讀狀態，過期目標不會造成錯誤跳轉。
- **Trade-offs / Risks**：
  - 停駐區內的面板平分高度，沒有可拖曳的分隔線；收合是唯一的調整方式，且不寫入版面檔。
  - Git 面板每 5 秒重新執行一次 `git status`（僅在可見時）；對極大的倉庫仍有 CPU 成本，但不阻塞 UI。逾時後不顯示部分結果，避免把不完整清單誤認為全部變更。
  - 輸出面板是 daemon `session.read` 的快照（每秒），不是串流；遠端 session 不顯示輸出。
  - 收件匣只記錄 App 執行期間發生的事件；App 關閉時 daemon 發出的 macOS 通知不會補進收件匣。每個視窗各有一份記憶體中的收件匣，同時開多個視窗時以最後寫入者為準。
  - 狀態列錯誤訊息以關鍵字分類，可能把少數非錯誤訊息記為錯誤（與 `wells desktop diagnose` 的分類一致）。
  - Herdr 的 `herdr-app inbox toast`（外部程式寫 JSON 產生通知）仍不支援；Wells 的收件匣只收 Wells 自己的事件。
- **Verification**：
  - Unit tests（`wells-app::panels::tests`，12 項）：空間樹（分頁標題、空窗格、遺失 session、遠端機器狀態）、Agent 排序與三種篩選、porcelain 解析（分支變體、重新命名、未追蹤、上限與「+N more」、無效紀錄）、20 000 筆輸出只保留上限、git 載入器（資料夾不存在、非倉庫、逾時、其他失敗、位元組上限、git 不存在）、輸出尾端界限與長行截斷、輸出目標（無焦點、釘選、已結束、遺失、遠端）、收件匣合併／排序／已讀／依目標標記／清除／控制字元、上限淘汰順序、持久化往返與無暫存檔殘留、損毀／版本／過大檔案改名備份、寫入執行緒 flush 與寫入失敗回報、目標定位（session、遠端 session、Space、面板、無目標）、面板生命週期（內建不可移除、顯示、堆疊順序、隱藏、註冊／重複註冊／移除／再註冊、移到底部、`show_dock`）。`layout_profiles::tests` 更新 Review 版面與已知面板清單。
  - GPUI headless（`wells-app/src/ui/panel_tests.rs`，6 項）：Review 版面右側依序為 Inspector→Git→Inbox、底部 Quick Reply 在 Output 上方，加入 Spaces 後在 Teams 下方，收合與展開；空間樹點擊 Space／分頁／窗格導覽；Agent 清單排序、點擊跳到掛載的窗格、篩選、釘選輸出、session 消失後的空狀態與「Follow focus」；收件匣點擊定位 session 並更新未讀數、失效目標顯示「no longer available」、重開視窗後保留項目與已讀狀態、清除；`Read all` 更新徽章與 `inbox_unread`、動作錯誤碼；`panel.focus` 自動複製內建版面、空目錄顯示「not a git repository」、隱藏／移到底部／移除 Quick Reply 後的面板生命週期。
  - `TestSandbox` 跨程序（`wells-cli/tests/panels_cli.rs`，4 項）：真實 git 倉庫 3000 個檔案（1500 個修改、1 個重新命名、1 個未追蹤）在背景執行緒載入時呼叫端持續執行、只列 500 個並回報其餘數量、重新命名原路徑、1 ms 期限逾時；空目錄、不存在的目錄、乾淨倉庫；真實 daemon 中的 session 結束後仍可讀取最後 200 行並定位，`wells rm` 後收件匣目標與輸出目標皆為「no longer available」；透過真實 `wells desktop state`／`run inbox.mark_all_read`／`run inbox.clear` 與桌面控制伺服器操作收件匣，參數錯誤回 `InvalidActionParams`，模擬重新啟動後已讀狀態保留。
