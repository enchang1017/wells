# F43 — 遠端機器管理介面

- **Status**: `done`
- **Dependencies**: F35

## Definition of Done

- [x] 擴充 F14 至 SSH 設定選擇、登入、重新命名、相容性檢查及升級
- [x] 測試離線、主機身分改變、取消登入與移除不終止遠端工作
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## Verification Record

- **ADR**: 審查 `ADR-0008`、`ADR-0009`、`ADR-0019` 後新增並接受 [ADR-0024](../docs/adr/ADR-0024-remote-machine-management.md)（已同步登錄於 `docs/adr/README.md`）。
- **Core & CLI** (`crates/wells-core/src/{machine,machine_mgmt,lib}.rs`, `crates/wells-cli/src/{machine,main}.rs`):
  - **SSH Config Discovery**：實作純函式 `parse_ssh_config` 與有界遞迴（`MAX_SSH_INCLUDE_DEPTH = 8` + canonicalized 循環防護）`discover_ssh_hosts`（支援 `WELLS_SSH_CONFIG` 覆寫），支援 `Host`（自動略過 `*`/`?`/`!` 與不安全名稱）、`HostName`、`User`、`Port`、`IdentityFile`、`ProxyJump`、`Match` 區段隔離、`#` 註解、雙引號與 `=`/空白分隔；CLI 新增 `wells machine discover [--ssh-config PATH] [--json]` 與 `wells machine add --from-ssh <SSH_ALIAS>`。
  - **結構化登入與安全取消**：實作 `classify_ssh_failure` 與 `login_machine`（`wells machine login <alias> [--interactive] [--no-tunnel] [--timeout SECS] [--json]`），以獨立 `process_group(0)` 執行 SSH 並對 `SIGINT`/`SIGTERM`/超時發送 `killpg(-pid, SIGTERM)` -> `SIGKILL`，明確分類 `connected` / `offline` / `host_key_changed`（含 `fingerprint_hint`、絕不禁用 `StrictHostKeyChecking`）/ `auth_required` / `cancelled` / `timeout`。
  - **重新命名**：實作 `MachineRegistry::rename` 與 `wells machine rename <old> <new> [--json]`，拒絕保留字 `local`、無效字元與重複別名，保留原主機設定並自動同步預設 `m-<alias>.sock`（保留自訂 `--local-socket`），僅停止舊本機隧道不影響遠端工作。
  - **相容性檢查與安全升級**：實作 `evaluate_remote_compatibility`、`check_machine_compatibility`（`wells machine check <alias> [--json]`）與 `build_upgrade_plan` / `upgrade_machine`（`wells machine upgrade <alias> [--dry-run] [--upgrade-cmd CMD] [--force] [--json]`），支援舊 daemon 空 `binary_version` 回退、拒擋 `host_key_changed` 與子 shell 注入指令，升級後自動重驗版本相容性。
  - **非破壞性移除**：為 `wells machine rm` 加上 `remove` alias，僅移除本機註冊與本機隧道監督器，絕不對遠端 daemon 發送 `session.kill` 或 `server.stop`。
  - 零修改 `crates/wells-app/` 與 `crates/wells-protocol/`。
- **Actual Verification Results** (`CARGO_NET_OFFLINE=true ./scripts/verify.sh` on `feat/f43-remote-machine-management`):
  - `bash -n` shell syntax check: **PASS**
  - `cargo fmt --all -- --check`: **PASS**
  - `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets -- -D warnings`: **PASS** (0 warnings)
  - Unit tests (`cargo test --workspace --lib --bins`): **454 passed, 0 failed** (`wells-core` 217 [含 `machine` + `machine_mgmt` 18 項單元測試], `wells-cli` 64, `wells-protocol` 29, `wells-tui` 17, `wells-app` 127)
  - Integration tests (`cargo test --workspace --test '*'`): **109 passed, 0 failed** (含 `crates/wells-cli/tests/machine_cli.rs` 3/3 與新增 `crates/wells-cli/tests/machine_management_cli.rs` 5/5：SSH 設定探索 + `--from-ssh` 匯入 + 重新命名、離線與主機身分改變分類與拒擋、登入 `SIGINT` 取消零孤兒進程與設定完好、相容性檢查 + `--dry-run` + 失敗處理 + 遠端升級後重驗、`wells machine remove` 後遠端 `TestSandbox` daemon 的運行中 session 仍維持 `running` 且可互動)
  - Sandbox leak check (`/tmp/w-*`): **PASS** (0 residual directories / 0 orphan processes)
