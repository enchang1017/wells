# F45 — 標準輸入輸出傳輸與非互動命令

- **Status**: `done`
- **Dependencies**: F43
- **ADR**: [ADR-0025](../docs/adr/ADR-0025-stdio-transport-and-noninteractive-exec.md)

## Definition of Done

- [x] 支援受信任的連線命令及無 PTY 執行，保留輸入、輸出、錯誤與退出碼
- [x] 驗證大流量、取消、版本不合與連線中斷
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## Verification Results (2026-12-16)

- **ADR**：已審查 `ADR-0009`、`ADR-0024` 並建立 `docs/adr/ADR-0025-stdio-transport-and-noninteractive-exec.md`。
- **Unit Tests（`cargo test --workspace --lib --bins`）**：485 passed, 0 failed（含 `wells-core::transport` 16 項純邏輯與記憶體內雙向 `duplex` 測試、`wells-core::machine` 1 項 `transport_command` 向後相容與驗證測試，以及 `wells-cli` CLI 解析驗證）。
- **Integration Tests（`crates/wells-cli/tests/transport_cli.rs` + `TestSandbox`）**：5 passed, 0 failed（1.44s），全 workspace 整合測試 115 passed, 0 failed：
  1. `exec_preserves_binary_stdin_stdout_stderr_exit_code_and_no_pty_across_modes`：驗證本機、`--transport-cmd`、已註冊 `--machine`（自訂 `transport_command`）與預設 SSH `-T` 回退皆無 PTY（`isatty == false`），精確保留含 NUL／非 UTF-8／UTF-8 之 `stdin`、`stdout`、`stderr`、`cwd`、`env` 與自訂退出碼 `42`。
  2. `exec_streams_multi_megabyte_bidirectional_payload_without_deadlock`：6 MiB 二進位 `stdin` -> `stdout` 與同時 >1 MiB `stderr` 雙向串流，SHA-256 與所有 16 KiB 區塊位元組完全一致、零死鎖。
  3. `exec_cancellation_and_timeout_terminate_stubborn_process_tree_with_zero_orphans`：`SIGINT`（退出碼 `130`）與 `--timeout-ms`（退出碼 `124`）皆能迅速終止忽略 `SIGTERM` 的頑固子進程與孫進程樹，驗證零孤兒進程。
  4. `exec_rejects_version_mismatch_and_non_protocol_banner_before_running_command`：遠端回傳不相容主版本（`2.0.0` / `9.0.0`）立即以退出碼 `70`（`version_mismatch`）拒絕且絕不送出 `ExecStart`；遠端輸出非協議 shell banner 以退出碼 `72`（`protocol_error`）拒絕。
  5. `exec_and_server_handle_abrupt_disconnect_cleanly_with_zero_orphans`：遠端於串流中途強制斷線回傳退出碼 `71`（`disconnected`）並附帶傳輸 stderr 診斷；客戶端於遠端執行頑固進程樹時強制斷線，伺服端（`wells transport stdio`）立即清理整個子進程群組、零孤兒進程。
- **品質門檻（`./scripts/verify.sh`）**：Shell 語法檢查、`cargo fmt --all -- --check`、`RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets -- -D warnings`、600 項 workspace 測試與 `/tmp/w-*` 殘留檢查全數通過。
