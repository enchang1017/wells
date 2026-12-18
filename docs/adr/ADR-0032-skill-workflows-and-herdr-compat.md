# ADR-0032: Wells Skill 工作流擴充、Herdr 對照驗證與文件防漂移（F42）

- **Status**: Accepted
- **Date**: 2026-12-19
- **Related Features**: `F42`, `F17`, `F38`, `F40`, `F41`, `F51`

## Context
ADR-0011 決定把 Wells Skill（`crates/wells-cli/assets/SKILL.md`）以 `include_str!` 內嵌在 `wells` binary，由 `wells skill print|install|status` 散佈給各家 Agent。之後 F35～F41 陸續加入短位址、範本、草稿保護投遞、父子監督、保留與恢復、共享版面（ADR-0030）與桌面控制端點（ADR-0031），但 Skill 只涵蓋團隊、等待、Needs You 與基本清理，Agent 不知道 `wells supervise`、`wells deliver`、`wells desktop` 與 `layout.*`。

F42 另外要求以範例腳本驗證 Herdr（`hc`、`herdr-app`）常用操作到 Wells 的對照及不支援項。審查時發現：

- Skill 與對照文件只是 Markdown，旗標改名或子命令移除時不會有任何測試失敗。
- `wells run --parent <name|t1>` 把字串原樣寫入 `parent_session_id`，而 `wells supervise --parent` 與父工作通知用解析後的 session ID 比對，因此只有傳完整 ID 時父子關係才成立。Herdr 的 `--parent` 接受位址，照抄的腳本會靜默失去監督與通知。
- Team 在最後一個成員結束時封存（ADR-0029 修訂）是 App 端行為，CLI 單獨使用時 Team 仍留在 `wells team ls`。
- 腳本若誤連到使用者的預設 daemon，`kill`／`rm` 會影響正在進行的工作。

## Options Considered
1. **只改寫 Skill 與文件**：成本最低，但無法保證內容與 CLI 一致，也無法證明對照表正確。
2. **文件旁附腳本，由人手動執行**：可證明一次，之後仍會漂移。
3. **腳本＋TestSandbox 自動執行＋文件 lint 測試**：腳本在隔離 daemon 實際執行每個對照；測試同時檢查腳本列出的每項操作都出現在對照文件中，並用真正的 clap 定義解析文件裡的每個 `wells` 指令。

## Decision
採用選項 3。

1. **Skill 新增章節**：子代理（啟動、`--parent`、`WELLS_PARENT_SESSION_ID` 回報、範本、`supervise`／`supervise-cancel`、`parent-notify`、`deliver`）、版面（共享版面語意、`wells desktop windows|state|actions|run|screenshot|diagnose` 與常用動作 id、關閉窗格即終止）、通知與 Needs You、清理（`kill`／`rm`／`rm --force`／`kill --all`、Team 封存條件）、結構化 API 參考（`wells schema` 中的 `layout.get|update|watch`、桌面端點方法與錯誤碼、目標位址格式）。
2. **對照文件 `docs/herdr-migration.md`**：表格欄位為 Herdr 操作、Wells 指令、狀態（supported／partial／unsupported）、說明與驗證腳本；結尾的狀態統計由測試核對。
3. **範例腳本 `examples/herdr-compat/`**：`lib.sh` 要求 `WELLS_SOCKET` 與 `WELLS_STATE_DIR`，且拒絕預設 socket（exit 64）。`01`～`07` 實際執行對照並印出 `ok <Herdr 操作> -> <Wells 指令>`；不支援項印出 `unsupported …`。`08` 以真實 CLI 斷言 Herdr 的寫法被拒（clap exit 2 或 `--help` 中沒有該旗標），並分類為 renamed／partial／unsupported。`run-all.sh` 建立 `mktemp` 隔離目錄、啟動並停止自己的 daemon。
4. **測試**：
   - `crates/wells-cli/tests/herdr_compat_cli.rs`：每支腳本各用一個 `TestSandbox` daemon 執行，斷言必要的 `ok` 行、unsupported 數量、腳本印出的每項操作都出現在對照文件，且結束後沒有遺留程序群組；另測試腳本拒絕非隔離環境。
   - `crates/wells-cli/src/doc_lint.rs`（僅測試編譯）：從 Skill 與對照文件的程式碼區塊及行內程式碼抽出 `wells …` 指令，以 `Cli::try_parse_from` 解析。`<…>` 佔位與 `...` 以字串代入；程式碼區塊必須完整解析，行內程式碼允許缺少必要參數（作為指令名稱引用），但未知子命令、旗標或不合法的值一律失敗。
   - `wells-app::desktop_actions` 測試：文件中 `wells desktop run` 之後的動作 id 必須存在於 `ActionRegistry`。
5. **`--parent` 正規化（`SessionManager::canonical_parent_id`）**：spawn 與 `update_meta` 先把父工作值修剪，若能解析為已知 session（短位址、名稱、ID 或唯一前綴）就存入該 ID，否則保留原值，維持遠端或尚未登錄 ID 的既有行為。

## Consequences
- **Positive**：Agent 從 Skill 即可完成子代理、版面、通知與清理流程；CLI 改名或移除旗標時，文件 lint 或對照測試會立即失敗；`--parent t1` 與 `--parent <name>` 和 Herdr 一樣可用。
- **Trade-offs / Risks**：
  - 桌面動作需要 Wells.app 執行，腳本在沙箱內只驗證「App 未執行」路徑；實際動作由 ADR-0031 的 `desktop_cli.rs` 與動作 id 測試涵蓋。
  - 行內程式碼的寬鬆規則可能放過缺少必要參數的範例；程式碼區塊仍需完整。
  - 對照表依 hc 0.1.23／herdr-app 0.1.21 的文件整理，Herdr 之後的新功能需要手動補列。
  - `canonical_parent_id` 在名稱與既有 session 撞名時會解析到該 session；仍可傳完整 ID 明確指定。
- **Verification**：
  - Unit tests：`doc_lint`（引號與跳脫、未結束引號、分隔符與註解、續行、未知子命令／旗標／錯誤值失敗、佔位代入、Skill 與對照文件解析、統計與表格一致、Skill 章節）、`desktop_actions`（文件動作 id 存在、抽取忽略散文與路徑）、`session::canonical_parent_id`（名稱、位址、前綴、未知值、空白）。
  - `TestSandbox`：`herdr_compat_cli.rs` 9 個測試涵蓋八支腳本與隔離保護。
