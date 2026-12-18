# F42 — Agent 操作指南與相容流程

- **Status**: `done`
- **Dependencies**: F38, F41

## Definition of Done

- [x] 擴充 Wells Skill 及結構化 API 說明，涵蓋子代理、版面、通知與清理
- [x] 用範例腳本驗證原 Herdr 常用操作到 Wells 的對照及不支援項
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## 驗收結果

- **ADR**：審查 ADR-0011（Skill 內嵌與團隊）、ADR-0022（父子監督）、ADR-0025（非互動執行）、ADR-0029 修訂（Team 自動封存）、ADR-0030（共享版面）、ADR-0031（桌面控制端點）後新增 [ADR-0032](../docs/adr/ADR-0032-skill-workflows-and-herdr-compat.md)，並登錄於 `docs/adr/README.md`。
- **Skill**（`crates/wells-cli/assets/SKILL.md`）：新增「5. Sub-Agents」「6. Layout」「7. Notifications & Attention」「8. Cleanup」「9. Structured API Reference」，涵蓋 `--parent`／`WELLS_PARENT_SESSION_ID`、`template run`、`supervise`／`supervise-cancel`、`parent-notify`、`deliver`、`wells desktop …` 與動作 id、`layout.get|update|watch`、`desktop.*` 方法與錯誤碼、`kill --all`、`rm --force`、Team 封存條件。
- **對照文件**：[`docs/herdr-migration.md`](../docs/herdr-migration.md)，67 列：supported 48、partial 11、unsupported 8。
- **範例腳本**：`examples/herdr-compat/01-terminals.sh` … `08-unsupported.sh` 與 `run-all.sh`；`lib.sh` 要求隔離的 `WELLS_SOCKET`／`WELLS_STATE_DIR`，拒絕預設 socket（exit 64）。
- **修正**：審查時發現 `wells run --parent <name|t1>` 原樣保存字串，`supervise --parent` 與父工作通知找不到子工作（重現：`wells run --bg --name c --parent lead …` 後 `wells supervise --parent lead` → `no child sessions found for parent lead`）。新增 `SessionManager::canonical_parent_id`，spawn 與 `update_meta` 會把名稱、短位址或唯一前綴解析為 session ID，未知值保留原樣。
- **實際執行**（2026-12-19，`main`）：
  - `cargo fmt --all -- --check`：通過
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過，0 警告
  - `cargo test --workspace`：764 passed，0 failed
  - 新增單元測試：cli `doc_lint` 8（引號與跳脫、未結束引號、分隔符與註解、續行與行內程式碼、未知子命令／旗標／錯誤值失敗、Skill 與對照文件中所有 `wells` 指令以真實 clap 解析、統計與表格列數一致、Skill 章節）、app `desktop_actions` 2（文件中的動作 id 皆存在於 `ActionRegistry`、抽取忽略散文）、core `session` 1（`canonical_parent_id`）。
  - `cargo test -p wells-cli --test herdr_compat_cli`（TestSandbox，每支腳本一個隔離 daemon，結束後無遺留程序群組）9/9 通過，並檢查腳本印出的每項 Herdr 操作都列在對照文件中。
  - `WELLS=$PWD/target/debug/wells sh examples/herdr-compat/run-all.sh`：exit 0，輸出 `ok` 42 行、`renamed` 5、`partial` 8、`unsupported` 8，例如：
    - `ok hc run <cmd> -> wells run -- <cmd> (streams output, returns exit code)`
    - `ok hc run --bg --parent <t> -> wells run --bg --parent <t> (name, address or ID)`
    - `ok hc wait --children all -> wells supervise --parent <t> (exit 1 when a child failed)`
    - `ok hc wait <t> --output X -> wells supervise <t> --match X (exit 3)`
    - `ok hc send refuses blocked -> wells deliver refuses blocked (--allow-while-blocked to override)`
    - `ok herdr-app without a running app -> wells desktop exits 3 (Wells.app is not running)`
    - `unsupported hc run --on <machine> -> wells exec --machine <alias> for non-interactive commands`
- **未納入**：桌面動作需要 Wells.app 執行，腳本在沙箱只驗證 App 未執行的路徑，實際動作沿用 F41 的 `desktop_cli.rs`；`wells attach` 為互動操作，由 `attach_cli.rs` 涵蓋；Herdr 的收件匣 toast、`run --rm`、`run --on`、`hc update`、依標籤放置窗格、窗格 mod、`terminal.keep`、權重式 `layout.resize` 皆列為不支援。
