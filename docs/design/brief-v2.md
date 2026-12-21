# Wells 介面設計 Brief（v2）

給 Hallmark 的設計需求。目標是做出 Wells 的設計系統與主要畫面的高擬真 HTML mockup，之後逐一移植到 GPUI。

## 目標與標竿

- 標竿：**Raycast**（macOS 原生感、浮動指令視窗、鍵盤優先）與 **Linear**（安靜的灰階層次、細緻分隔、清楚的資訊層級、克制的強調色）。
- 現況問題：每個畫面各自決定間距、字級、圓角與層次，看起來像工程師拼出來的。側欄擠、看不出層級、元件風格不一致。
- 要的感覺：安靜、密度適中、層級一眼可讀；需要注意的東西才有顏色。

## 品牌與既有限制

- 深色為主（之後再補淺色）。App Icon 是霧面炭黑 `#161618` 加暖象牙 `#EFECE4`，品牌色可從這裡延伸。
- 終端字型：JetBrainsMono Nerd Font Mono／SF Mono；介面用系統 sans（SF Pro）。
- 實作是 Rust **GPUI**（與 Zed 相同框架）。可用：圓角、邊框、單層陰影、半透明色、簡單動畫（透明度、位移、脈衝）。**避免**：背景模糊（backdrop blur）、複雜漸層、CSS 濾鏡、依賴網頁字型的效果。mockup 只用 GPUI 做得到的效果。
- 狀態色需要固定語意：working、needs you（藍色，需要使用者注意時亮起）、done、error、idle、exited。

## 資訊架構（現在的 App）

- **最上排**：Spaces（每個 Space 綁一個資料夾，名稱取資料夾最後一層）、右上角 Inspector 開關。
- **左側欄 Teams**：Space → Team → Agent 三層。Team 有名稱、分支、資料夾；Agent 有提供者圖示（Claude Code、Codex 等）、名稱、Lead／Worker、狀態。另有 Standalone 群組。頁尾：Wells Skill、History（⌘Y）。標題列：「Teams」、Agents 數量、「+ Agent ⌘N」。
- **中間**：分頁列（All、各終端分頁）＋分割窗格的終端。團隊主畫面有 Dashboard｜Workflow｜Git 三種檢視。
- **右側面板**：
  - **Radar（新）**：團隊數、各團隊執行中的 agent 數；需要你時（等待回覆、剛做完未看、出錯）亮藍色並輕微脈衝，最上方是「Needs you」清單，點一下跳到該 agent。
  - **Inspector**：選中 agent 的卡片（圖示、ID、狀態、提供者・團隊）、Workspace（資料夾、分支）、動作（Add to Team、Kill）、Activity、Git Changes、Notifications。
- **工具浮動視窗（新）**：⌘P 的 Quick Go To 同時列出 Space、Team、分頁、Agent 與工具（Git、Jira、Dev Tools、Inbox、History）。選工具開成置中的浮動視窗，Esc 關閉；右上角「釘選」把它變成上方的一個分頁。
- **Git 工具**：Graph（分支側欄＋commit 圖＋詳情）與 Changes（Unstaged／Staged 清單、diff、commit 訊息框）兩種模式；資料夾＝團隊資料夾，否則 Space 資料夾；不是 repo 時有清楚的空狀態。
- **設定（⌘,）**：Workspace、Updates、Skills 等分頁。
- **啟動器（⌘N）**：選 agent 提供者（沒安裝的顯示灰色）、資料夾、第一則訊息。

## 交付內容

1. **設計系統**（`tokens.css`＋說明）：色彩（背景層級 3–4 階、文字 3 階、分隔線、強調色、狀態色）、字級（含等寬）、間距尺度、圓角、陰影／層次、動畫時間。每個 token 註明在 GPUI 的對應方式。
2. **元件**：按鈕（主要／次要／幽靈／危險）、圖示按鈕、分段控制、列表列（可選取、hover、帶狀態點）、群組標題、卡片、標籤（Lead／Worker）、狀態點、空狀態、浮動視窗外框（含釘選、關閉）、分頁、輸入框、快捷鍵提示（⌘N 這類）。
3. **畫面**（每個都做 loading／empty／error／full 四種狀態中有意義的那些）：
   - 主工作區：上排 Spaces＋左側 Teams（2–3 個團隊、多個 agent、一個在等你、一個剛做完）＋終端＋右側 Radar。
   - 同上但右側是 Inspector。
   - ⌘P Quick Go To（含工具區）。
   - Git 浮動視窗：Graph 模式、Changes 模式、不是 repo 的狀態；以及釘成分頁後的樣子。
   - 啟動器（⌘N）。
   - 設定頁（Updates 分頁與 Skills 分頁）。
4. **設計取捨說明**：每個畫面為什麼這樣排、層級如何呈現、哪些地方刻意不用顏色。

## 驗收

- 側欄一眼分得出 Space／Team／Agent 三層，窄寬度（220px）不擠。
- 畫面上同時只有「需要你」的東西是飽和的藍色。
- 每個元件都能用上面的 token 描述，沒有一次性的數值。
- 鍵盤優先：每個主要動作都看得到快捷鍵提示。
