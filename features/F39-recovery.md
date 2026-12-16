# F39 — 保留終端與故障恢復

- **Status**: `done`
- **Dependencies**: F35

## Definition of Done

- [x] 明確選擇保留，重啟按最後目錄及可信任的恢復資訊重建，研究 OSC 7577 相容
- [x] 測試崩潰、失效目錄、手動終止、無效恢復指令與重複啟動
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## Verification Record

- **ADR**: 新增並接受 [ADR-0023](../docs/adr/ADR-0023-preserved-terminals-and-recovery.md)（已同步登錄於 `docs/adr/README.md`）。
- **OpenRPC & Protocol** (`crates/wells-protocol`):
  - 新增 `session.preserve`、`session.recover`（`ALL_METHODS` 增至 26 個 RPC 方法）與 `RecoverySource`、`RecoverySkipReason`、`RecoveredSessionInfo`、`SkippedRecoveryInfo`、`SessionPreserveParams`、`SessionPreserveResult`、`SessionRecoverParams`、`SessionRecoverResult`，全數同步 OpenRPC 1.3.2 schema。
  - 零修改 `SessionInfo`、`SessionSpawnParams`、`SessionMeta`、`DaemonEvent` 及 `crates/wells-app/`。
- **Core Engine & CLI** (`crates/wells-core/src/{osc_recovery,recovery,session,server,client,lib}.rs`, `crates/wells-cli/src/{recovery,main}.rs`):
  - 明確選擇保留（`wells run --preserve [--resume-cmd <CMD>]`、`wells preserve <TARGET> [--on|--off] [--resume-cmd <CMD>] [--clear-resume-cmd]`），透過獨立原子持久化側檔 `<state_dir>/recovery/<session_id>.json` 記錄狀態、生命週期旗標與恢復譜系。
  - 內建 chunk-safe（1-byte 切割安全、BEL/ST、4096 bytes 上限）`OscRecoveryScanner` 追蹤即時最後目錄（OSC 7）與 OSC 7577 Program Resume Protocol（每會話隨機 256-bit `OSC7577_TOKEN` + 純 Rust RFC 6234 SHA-256 `mac` 驗證、base64 JSON/NUL `argv` 解碼、`clear=1` 清除）。
  - `validate_recovery_plan` 實施嚴格信任白名單（`UserExplicit` -> 驗證後 `Osc7577` -> 內建 `AgentAdapter` 原生恢復 -> `OriginalCommand` / `ShellFallback`），拒擋 shell 元字元與直譯器 `-c` 包裝；失效目錄依 `last_cwd` -> 原 `cwd` -> `$HOME` -> `/tmp` -> `/` 安全降級並附警告；`wells kill` 手動終止永遠不復活；`recovery_lock` 與 `recovered_into_session_id` 防止並發及多代重啟重複啟動。
  - `DaemonServer::run` 啟動自動恢復（可由 `WELLS_DISABLE_AUTO_RECOVERY=1` 停用）並提供 `wells recover [--dry-run] [--target <ID>] [--include-exited] [--json]`。
- **Actual Verification Results** (`./scripts/verify.sh` on `feat/f39-preserved-terminals-and-recovery`):
  - `bash -n` shell syntax check: **PASS**
  - `cargo fmt --all -- --check`: **PASS**
  - `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets -- -D warnings`: **PASS** (0 warnings)
  - Unit tests (`cargo test --workspace --lib --bins`): **433 passed, 0 failed** (`wells-protocol` 29, `wells-core` 207 [含 `osc_recovery` 7 + `recovery` 7], `wells-cli` 63, `wells-tui` 17, `wells-app` 117)
  - Integration tests (`cargo test --workspace --test '*'`): **103 passed, 0 failed** (含 `crates/wells-cli/tests/recovery_cli.rs` 5/5 全數通過：崩潰後 `last_cwd` + OSC 7/7577 重建、失效目錄安全降級警告、`wells kill` 不復活、惡意 OSC 7577 與無效 `--resume-cmd` 拒擋、並發與連續 `wells recover` 零重複啟動)
  - Doc-tests (`cargo test --workspace --doc`): **PASS**
  - Sandbox leak check (`/tmp/w-*`): **PASS** (0 residual directories / 0 orphan processes)
