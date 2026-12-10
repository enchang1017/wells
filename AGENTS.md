# AGENTS.md — `wells` Engineering & Agent Operating Manual

本文件定義所有人類開發者與 AI Coding Agents 在 `wells` 專案中**必須遵守**的開發流程、ADR 規範、Feature 領取制度、成本導向測試策略，以及 Git Hooks 品質門檻。

---

## 1. 專案文件導覽

- **系統架構與圖表**：`docs/architecture.md`
- **架構決策記錄（ADR）**：`docs/adr/README.md`
- **Feature 看板與領取清單**：`features/README.md`
- **測試 Harness**：`crates/wells-test-harness/`
- **驗證與 Git Hooks 腳本**：`scripts/verify.sh`、`scripts/install-hooks.sh`、`.githooks/`

---

## 2. 標準開發流程（Mandatory Workflow）

每次開工必須嚴格遵守以下順序：

1. **先寫 / 檢查 ADR（架構決策先行）**
   - 凡涉及 **IPC 協議、Crate 邊界、外部核心依賴、macOS 系統層機制、安全/權限模型、測試架構** 的新增或變更，**動工寫程式碼前**必須先在 `docs/adr/` 建立 `ADR-XXXX-*.md` 並更新 `docs/adr/README.md`。
2. **領取 Feature Item（Claim Before Coding）**
   - 到 `features/README.md` 挑選一個「前置依賴皆為 `done`」的 item（如 `F01`）。
   - 將該 item 在 `features/README.md` 與 `features/FXX-*.md` 的狀態更新為 `in_progress`。
   - 一次專注完成一個 item，不跨範圍偷渡未規劃的變更。
3. **Subagent + `git worktree` 隔離開發（Mandatory Isolation）**
   - **所有功能開發工作都必須委派給獨立 Subagent 執行**，主 Agent 負責協調、審查、合併與品質把關。
   - 每個 Feature 必須透過 **`git worktree`** 切出獨立分支（存放於 `.worktrees/<feat-slug>`，例如 `git worktree add .worktrees/f01 -b feat/f01-protocol-and-schema main`），不得直接在 `main` 上開發。
   - 在 worktree 內完成實作、通過所有測試與 `pre-commit` commit 後，由主 Agent 審查並 **merge 回 `main`**，隨即清理 worktree（`git worktree remove`）與已合併分支（`git branch -d`）。
4. **實作 + 依成本補齊完整測試**
   - 嚴格依據第 3 節「成本導向測試策略」撰寫對應的 **Unit Tests** 與 **Integration Tests**。
   - 若需要新的測試輔助工具或 Mock Agent，優先擴充 `crates/wells-test-harness`，不要在測試檔裡複製貼上脆弱的 setup 程式碼。
5. **通過所有品質門檻（本地 Hooks + GitHub Actions CI）**
   - 確保 `.githooks/pre-commit`（靜態分析 + Rust 分析 + Unit Tests + Integration Tests）與 `.githooks/pre-push` 全數通過。
   - **禁止使用 `git commit --no-verify` 或 `git push --no-verify`** 跳過檢查。
   - 推送後確認 GitHub Actions CI（`macos-latest`）全數綠燈。
6. **結案（Close Item）**
   - 勾選 `features/FXX-*.md` 的所有 Definition of Done 項目，將狀態改為 `done`，並同步更新 `features/README.md`。

---

## 3. 成本導向測試策略（Cost-Based Testing Policy）

寫測試前，**必須主動評估測試成本與訊號價值**，精準決定哪些行為該寫 **Unit Test**、哪些該寫 **Integration Test**。

### 3.1 決策矩陣

| 維度 | Unit Test（`--lib` / 模組內 `#[cfg(test)]`） | Integration Test（`tests/*.rs` + `wells-test-harness`） |
| :--- | :--- | :--- |
| **執行成本** | 極低（微秒～毫秒級，純記憶體，無 OS I/O） | 中～高（百毫秒～數秒，會起真實 socket / PTY / 子進程） |
| **適用場景** | **純邏輯、演算法、狀態機、Parser、編解碼、驗證、錯誤分支、大量排列組合與極端邊界輸入** | **跨進程 / 真實 macOS OS 邊界行為、多元件整合契約、端到端 CLI 工作流** |
| **在本專案的具體例子** | • JSON-RPC 2.0 序列化/反序列化與錯誤碼<br>• OpenRPC schema 結構與欄位完整性<br>• OSC 7501 **1-byte 拆塊**、ST/BEL、UTF-8 混排、超長未閉合序列防護<br>• `vt100` ANSI 渲染、scrollback 截斷、raw ring buffer 環狀覆寫<br>• Session target 名稱 / ID / 唯一前綴 / 模糊前綴解析<br>• 特殊鍵（`ctrl-c`, `esc`）編碼與 detach key 偵測<br>• Wait 狀態條件匹配器<br>• 通知 cooldown 去重、字元跳脫、`launchd` plist XML 產生與 JSON hook merge | • 真實 macOS Unix Domain Socket 綁定、20 並發連線、stale socket 復原<br>• `wells server start / stop / status` 背景 detach 與 PID 管理<br>• 真實 `portable-pty` 子進程啟動、環境變數注入、exit code 傳遞<br>• 忽略 `SIGTERM` 的頑固進程樹 `killpg` → `SIGKILL` 零孤兒驗證<br>• Mock Agent OSC 7501 實時串流 + `7501;?` 探測 ACK<br>• 無 TTY detached hook 呼叫 `wells report`<br>• Agent-spawning-Agent 完整鏈路（`run --bg` → `wait` → `read` → `send`）<br>• 真實 PTY 驅動 `wells attach` + `SIGWINCH` resize + `Ctrl+\` detach/re-attach |
| **目標規模** | 高密度、窮舉邊界條件（幾十到上百個案例都只在數十毫秒內跑完） | 精煉高價值關鍵路徑（每個 feature 覆蓋 3–8 條核心 OS/端到端路徑，單測試目標 < 2s） |

### 3.2 強制原則（Anti-Patterns to Avoid）
1. **禁止用昂貴的 Integration Test 測純邏輯排列組合**：例如不要為了測 20 種 OSC 7501 格式錯誤就開 20 個 PTY 子進程——那 20 個邊界案例全部寫成 Unit Test，Integration Test 只需 1–2 個案例驗證真實 PTY 管線接線正確。
2. **禁止在 Unit Test 裡過度 Mock OS 系統呼叫來假裝測過邊界**：像 `SIGWINCH`、Unix socket 權限、process group 清理、raw terminal detach，這些只有真實 macOS OS integration test 才給得出真實信心。
3. **禁止用裸 `std::thread::sleep` 等待非同步狀態**：一律使用 `wells-test-harness` 的 `wait_until`、`wait_for_output`、`RawSocketClient::recv_json(timeout)` 等事件/條件驅動等待，並附帶明確超時。
4. **所有 Integration Test 必須使用 `TestSandbox`**：確保 socket 路徑 < 104 bytes、強制設定 `WELLS_DISABLE_NOTIFICATIONS=1`、結束時自動驗證零孤兒進程與零 `/tmp/w-*` 殘留。

---

## 4. Git Hooks 規範（`pre-commit` & `pre-push`）

本專案透過版控內的 `.githooks/` 強制把關（初次 clone 後執行 `./scripts/install-hooks.sh` 啟用）：

### `pre-commit`（每次 commit 必跑）
1. **Shell 靜態語法檢查**：`bash -n scripts/*.sh .githooks/pre-commit .githooks/pre-push`（若有安裝 `shellcheck` 則一併執行）
2. **格式化檢查**：`cargo fmt --all -- --check`
3. **Rust 靜態分析**：`RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets -- -D warnings`
4. **Unit Tests**：`cargo test --workspace --lib --bins`
5. **Integration Tests**：`cargo test --workspace --test '*'`
6. **沙盒殘留檢查**：確認無殘留 `/tmp/w-*` 測試目錄

### `pre-push`（每次 push 必跑）
1. 執行完整 `./scripts/verify.sh`（涵蓋 fmt、clippy、unit tests、integration tests、doc-tests、殘留檢查）
2. **完整 Workspace 建置驗證**：`cargo build --workspace --all-targets`
3. 確認沒有遺漏未檢查的編譯警告或過期 doc-test

---

## 5. macOS 優先工程紅線

1. **Unix Socket 路徑長度**：macOS `sockaddr_un.sun_path` 上限為 **104 bytes**（含 NUL），所有預設與測試 socket 路徑必須通過長度斷言。
2. **禁止在 Tokio 多執行緒進程中呼叫 `fork()`**：背景 daemon 啟動必須使用 re-exec（`Command::new(current_exe)` + `process_group(0)` / `setsid`）。
3. **零孤兒進程紀律**：所有 PTY 子進程必須在獨立 process group 執行，終止時使用 `killpg(-pgid, SIGTERM)` 並在寬限後升級 `SIGKILL`。
4. **零警告政策**：workspace 與所有 crate 維持 0 `clippy` warning、0 `rustc` warning、0 unused dependency warning（Rust 2024 edition）。
