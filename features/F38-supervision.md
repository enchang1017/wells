# F38 — 父子工作監督

- **Status**: `done`
- **Dependencies**: F37

## Definition of Done

- [x] 等待子工作集合、輸出條件、限時回報及結束碼，提供可驗證的中斷結果
- [x] 父工作通知可關閉，子工作結束或等待人工處理時不干擾草稿
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## Verification Record

- **ADR**: 新增並接受 [ADR-0022](../docs/adr/ADR-0022-parent-child-supervision.md)（已同步登錄於 `docs/adr/README.md`）。
- **OpenRPC & Protocol** (`crates/wells-protocol`):
  - 新增 `session.supervise`、`session.supervise_cancel`、`session.parent_notify`（共 24 個 RPC 方法）與 `SuperviseMode`、`SuperviseStatus`、`OutputCondition`、`OutputMatchResult`、`ChildJobStatus`、`SuperviseProgressReport`、`InterruptAction`、`ChildInterruptResult`、`InterruptReport`，全數同步 OpenRPC 1.3.2 schema。
  - 零修改 `SessionInfo`、`SessionSpawnParams` 及 `crates/wells-app/`。
- **Core Engine & CLI** (`crates/wells-core/src/supervision.rs`, `session.rs`, `server.rs`, `client.rs`, `crates/wells-cli/src/supervision.rs`, `main.rs`):
  - 支援顯式多子目標集合（自動去重）與 `--parent` / `$WELLS_SESSION_ID` 子工作自動展開、`--all` / `--any` 聚合、子字串與正規表示式輸出條件（含非法 regex `-32602` 拒絕）、週期性限時回報（`--report-interval-ms`）、逾時（`124`）、`killpg` 可驗證中斷報告（逾時中斷、`session.supervise_cancel` 與 CLI `SIGINT` 退出碼 `130`）。
  - 實作決定性 CLI 退出碼：`0`（completed）、`1`（failed）、`2`（needs_you）、`3`（output_matched）、`124`（timed_out）、`130`（interrupted）。
  - `ParentNotificationDispatcher` 透過 F37 `session.deliver`（`timeout_ms: Some(0)`、`allow_while_blocked: false`、冪等鍵去重）投遞子工作結束與 `Blocked` 通知，保護父工作草稿且絕不誤自動確認 `Blocked` 父工作；支援透過 `wells parent-notify --off` 或 `wells supervise --no-notify-parent` 完全關閉（零位元組注入）。
- **Actual Verification Results** (`./scripts/verify.sh` on `feat/f38-parent-child-supervision`):
  - `bash -n` shell syntax check: **PASS**
  - `cargo fmt --all -- --check`: **PASS**
  - `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets -- -D warnings`: **PASS** (0 warnings)
  - Unit tests (`cargo test --workspace --lib --bins`): **398 passed, 0 failed** (`wells-protocol` 28, `wells-core` 193, `wells-cli` 61, `wells-tui` 17, `wells-app` 99)
  - Integration tests (`cargo test --workspace --test '*'`): **96 passed, 0 failed** (含 `crates/wells-cli/tests/supervision_cli.rs` 5/5 全數通過)
  - Sandbox leak check (`/tmp/w-*`): **PASS** (0 residual directories / 0 orphan processes)
