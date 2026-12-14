# ADR-0016: 端對端 GUI 實機點擊、快捷鍵與 Metal 畫面回歸測試（F62）

- **Status**: Accepted
- **Date**: 2026-12-14
- **Related Features**: `F62` (extends `F26` / `ADR-0015`)

## Context
在快速迭代 `wells-app`（GPUI 0.3.0）期間，多次發生「單元測試全過，但實機打開視窗點擊某顆按鈕、雙擊標題列、按 `⌘W` / `⌘,` / `⌘P` / `⌘D` 或切窄視窗時壞掉」的回歸問題。既有 `F26` 已建立最小 `VisualTestContext` 測試與靜態空畫面 Metal 比對（`scripts/gui-visual.sh`），但涵蓋面有限：
- 尚未系統性覆蓋畫面上**所有主要按鈕的實際座標點擊**與**全部核心快捷鍵**。
- 原生 Metal 執行器（`wells-gui-visual`）只渲染單張未連線空視窗，沒有對接真實 `TestSandbox` daemon 實測「開啟視窗 → 點擊按鈕與快捷鍵 → 驗證狀態與畫面未崩潰」。
- 使用者明確要求將「開起來實際點畫面上的按鈕與快捷鍵、確保改動不讓使用者畫面掛掉」納入正式 Feature 與自動化回歸測試門檻。

## Decision
採用成本分層的**雙軌 GUI 互動回歸架構**（延續 ADR-0004 與 ADR-0015）：

1. **穩定的互動 Hit-Target 識別（`crates/wells-app/src/ui.rs` 及子模組）**：
   - 畫面上所有核心互動按鈕（標題列空白區、搜尋圖示、設定齒輪、新增/分割/分頁、側欄 Team/Session/Dashboard/Workflow 項目、Needs You 快速回覆與選項、Inspector、History、Agents 面板、設定開關、窗格與分頁關閉鈕）一律具備穩定的 `ElementId` 或可查詢的 GPUI 佈局邊界（`debug_bounds`），測試以「實際排版後的控制項中心點」送出滑鼠點擊事件，禁止依賴脆弱寫死像素座標。
2. **Tier 1 — 全介面無頭互動回歸測試（每次 `pre-commit`、`./scripts/verify.sh` 與 GitHub Actions CI 必跑）**：
   - 以 GPUI `#[gpui::test]` + `VisualTestContext` 建立完整 `WellsAppView`（注入真實多 Team / Lead / Worker / Needs You / Standalone / History 資料，以及一組對接真實 `TestSandbox` daemon 的即時案例）。
   - 逐一執行：
     - 實際點擊每顆主要畫面按鈕與送出每組核心快捷鍵（`⌘D`, `⌘⇧D`, `⌘T`, `⌘W`, `⌘[`/`⌘]`, `⌘1`/`⌘2`, `⌘P`, `⌘,`, `⌘I`, `⌘H`, `⌘N`, `Esc`, 標題列雙擊縮放、滾輪捲動、拖曳選字 + `⌘C`）。
     - 每次互動後執行完整 GPUI 繪製（`cx.draw`），驗證狀態正確轉換、彈窗／輔助面板開啟時隱藏 PTY 不漏接鍵盤事件、目標按鈕邊界非零且可點、窄視窗（`720×520`）與寬視窗（`1440×900`）切換零 panic。
   - 透過 `cargo test -p wells-app --lib` 自動納入 `pre-commit`、`./scripts/verify.sh` 與 GitHub Actions CI。
3. **Tier 2 — 原生 macOS AppKit + Metal 實機互動 Smoke Runner（`scripts/gui-visual.sh e2e`）**：
   - 擴充 `crates/wells-app/src/bin/gui_visual.rs` 新增 `e2e [--out-dir <DIR>]` 子模式：
     - 啟動隔離的 `TestSandbox` 真實 `wells-core` daemon（絕不碰觸使用者本機正式 daemon 或個人 session）並預載團隊與活躍終端 session。
     - 在 macOS AppKit 主執行緒開啟真實 `WellsAppView` Metal 視窗（`1280×820`），依序實際派發點擊與快捷鍵（Live Workspace → `⌘D` 分割與 `⌘T` 分頁 → `⌘P` 搜尋面板 → `⌘,` 設定面板切換 → `⌘I` Inspector / Agents 面板 → `⌘H` History 抽屜 → 窄視窗響應式佈局 → 清理結束）。
     - 每一步呼叫 `window.draw(cx)` + `window.render_to_image()` 擷取真實 Metal 畫面，驗證圖片尺寸正確且非空白／單色故障畫面，並輸出各步驟 PNG 截圖供人工或 Agent 視覺檢視；任何步驟失敗或殘留 `/tmp/w-*` / 孤兒進程即以非零碼退出。
   - 納入 `scripts/gui-visual.sh e2e` 並更新 `docs/gui-testing.md`。

## Consequences
- **Positive**: 未來任何修改若造成按鈕失靈、點擊被遮擋、快捷鍵衝突、窄視窗崩潰或畫面渲染白屏，都會在本地 `pre-commit` 與 CI 第一時間被攔截；需要實機視覺驗收時一行 `./scripts/gui-visual.sh e2e` 就能跑完整套原生 macOS Metal 畫面點擊並吐出截圖，不依賴 macOS Accessibility / Computer Use 權限彈窗。
- **Trade-offs / Risks**: 原生 Metal `e2e` 模式需要 macOS Aqua 視窗系統（無頭 SSH / CI runner 無法開 AppKit 視窗），因此維持 Tier 1 跑在所有 `pre-commit` / CI、Tier 2 作為本機 macOS 實機驗證指令。
- **Verification**:
  - `./scripts/verify.sh`（涵蓋全部 Tier 1 GPUI 點擊與快捷鍵回歸測試）全數通過且 0 warnings。
  - 在本機 macOS 實際執行 `./scripts/gui-visual.sh e2e`，確認全步驟通過、零孤兒進程，並檢視產出的真實 Metal PNG 截圖。
