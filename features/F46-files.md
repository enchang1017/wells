# F46 — 跨機器檔案工作流

- **Status**: `done`
- **Dependencies**: F45, F32
- **ADR**: [ADR-0026](../docs/adr/ADR-0026-cross-machine-file-workflows.md)

## Definition of Done

- [x] 對指定機器讀取、傳送、寫入及精準替換，支援貼上附件
- [x] 覆寫有預覽，來源已變更或路徑不明時中止，失敗不留半份檔案
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## Verification Results (2026-12-17)

- **ADR**：已審查 `ADR-0018`、`ADR-0025` 並建立 `docs/adr/ADR-0026-cross-machine-file-workflows.md`（於 `docs/adr/README.md` 索引）。
- **Unit Tests（`cargo test --workspace --lib --bins`）**：509 passed, 0 failed（含 `wells-core::files` 13 項純邏輯／失敗分支與 `tokio::io::duplex` 記憶體內跨端協議測試、`wells-core::osc_recovery` 1 項增量串流 `Sha256Hasher` 測試，以及 `wells-cli` 1 項 `wells file` 子命令與互斥旗標解析測試）。
- **Integration Tests（`crates/wells-cli/tests/file_workflow_cli.rs` + `TestSandbox`）**：4 passed, 0 failed（0.75s），全 workspace 整合測試 120 passed, 0 failed：
  1. `file_workflow_read_preview_write_and_exact_replace_over_machine_transport`：透過已註冊 `--machine`（`wells transport stdio`）驗證 `--create-only`/`--create-parents`、`read --json`（完整與 `--offset`/`--limit` 切片）及原始輸出、`write --preview` 與 `replace --preview` 統一差異預覽不改動原檔、`replace --expected-sha256` 原子提交、多筆歧義中止（退出碼 `5`）與 `--all`、顯式 `--cwd` 相對路徑及 stdin 寫入，零 `.wells-tmp-*` 殘留。
  2. `file_workflow_source_changed_and_overwrite_guards_abort_cleanly`：讀取 `sha256` 後模擬外部併發修改，驗證 `write`/`replace`/`send` 帶舊 `--expected-sha256` 皆回傳退出碼 `4`（`source_changed`）並保留外部修改且零暫存檔；驗證 `send` 未帶 `--expected-sha256` 與 `--force` 時拒絕覆寫既有檔案（退出碼 `6`、`target_already_exists`），帶最新 `sha256` 時原子成功。
  3. `file_workflow_ambiguous_path_directory_failure_and_interrupted_transfer_leave_zero_half_files`：驗證相對路徑、`..` 遍歷、`~`、目錄結尾斜線以退出碼 `2`（`ambiguous_path`）中止；寫入至既有目錄以 `is_directory` 安全失敗；透過跨進程 Python 傳輸代理在送出首個 64 KiB `StdinChunk` 後刻意斷線（不送 `StdinEof`），驗證覆寫既有檔案與新建檔案皆零半份檔案、原檔完好、零 `.wells-tmp-*` 殘留。
  4. `file_workflow_binary_send_and_remote_stage_attachment_with_paste_and_size_cap`：驗證 256 KiB 二進位檔（含 NUL、`0xFF`、非 UTF-8、CRLF/LF）經 `wells file send` 與 `read --json`（`content_base64`）逐位元組及 SHA-256 完全一致；驗證 `stage-attachment` 遠端建立 `0700` 目錄與 `0600` 檔案、檔名消毒與 `--paste --session` 實機投遞至 PTY；驗證 `--max-bytes` 超限拒絕（退出碼 `7`、`attachment_too_large`）且零遠端暫存檔殘留。
- **品質門檻（`./scripts/verify.sh`）**：Shell 語法檢查、`cargo fmt --all -- --check`、`RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets -- -D warnings`、629 項 workspace 測試（509 unit + 120 integration）與 `/tmp/w-*` 殘留檢查全數通過。
