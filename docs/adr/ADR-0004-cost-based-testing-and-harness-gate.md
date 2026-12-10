# ADR-0004: 成本導向測試分層策略與 Harness / Git Hooks 強制門檻

- **Status**: Accepted
- **Date**: 2026-12-10
- **Related Features**: `F00`（以及所有 `F01`–`F14`）

## Context
終端 Runtime 涉及 PTY、Unix Socket、非同步事件與子進程清理。若全部寫成重型端到端測試會非常慢且容易 flaky；若只寫單元測試則無法抓到 macOS PTY、`SIGWINCH`、process group 孤兒洩漏或真實 socket 問題。

## Options Considered
1. **只寫 Unit Tests**：速度快，但會漏掉大量真實 macOS OS 邊界 bug。
2. **全部寫 E2E / Integration Tests**：覆蓋真實環境，但成本高、執行慢、難以測試所有邊界排列組合。
3. **成本導向分層測試 + 先建 Harness（`F00`）+ Git Hooks 強制把關**：
   - 用低成本 Unit Test 窮舉純邏輯與邊界條件。
   - 用受控、隔離的 `wells-test-harness` 執行關鍵 OS 邊界 Integration Tests。
   - 透過 `pre-commit` / `pre-push` hooks 強制把關，確保每次提交都通過靜態分析、Unit Test 與 Integration Test。

## Decision
1. **先完成 `F00-test-harness` 才能開發任何業務功能（`F01+`）**。
2. **依成本分層撰寫測試**（詳見 `AGENTS.md` 測試決策矩陣）：
   - **Unit Tests（ms 級、零 OS 資源）**：負責所有純邏輯、狀態機、parser、codec、schema、錯誤分支與邊界輸入。
   - **Integration Tests（s 級、真實 macOS 資源）**：只測跨進程 / OS 邊界行為（Unix socket、真實 PTY、信號、process group 清理、無 TTY hook、端到端 CLI 串接），一律透過 `TestSandbox`、`ProcessGuard`、嚴格 timeout 執行。
3. **Git Hooks 強制驗證（`.githooks/`）**：
   - `pre-commit`：格式化 + Rust 靜態分析（`clippy -D warnings`）+ 腳本語法檢查 + Unit Tests + Integration Tests + 殘留清理檢查。
   - `pre-push`：完整驗證（包含 doc-tests、workspace 完整建置與全量測試）。

## Consequences
- **Positive**: 測試套件同時兼具高速度、高信心與零孤兒進程紀律；每次 commit 都是可運作且驗證過的狀態。
- **Trade-offs / Risks**: 隨 Integration Tests 增加，須持續控制單一測試執行時間（目標 < 1–2s），避免把應屬於 Unit Test 的案例錯放進 Integration Test 拖慢 `pre-commit`。
- **Verification**: `.githooks/pre-commit` 與 `.githooks/pre-push` 每次提交與推送自動驗證。
