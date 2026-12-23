# F79 — 從 App 一鍵在遠端 Mac 安裝／更新 Wells

- **Status**: `done`
- **Dependencies**: F43（遠端機器管理）、F76（更新後重開）、F78（機器選擇與相容性閘門）
- **ADR**: [ADR-0057](../docs/adr/ADR-0057-remote-wells-install-over-ssh.md)

## 目標

遠端沒有 Wells 或版本較舊時，不必手動安裝：在 New Space、Settings › Machines 或 `wells machine install <alias>` 確認一次，Wells 就經 SSH 把和本機相同 build 的 `wells` 放到遠端 `~/.local/bin/wells`、啟動 daemon 並驗證相容。

## 範圍

- `wells_core::remote_install`：平台探測、固定安裝腳本、stdin 串流、SHA-256 驗證、原子替換、錯誤分類、登錄 `remote_wells_bin`／`remote_socket`。
- CLI：`wells machine install`；`wells machine upgrade` 沒有 `--upgrade-cmd` 時走內建安裝。
- App：New Space 的 Install Wells、Settings › Machines 的 Install／Update，確認與進度。
- 測試隔離：`RemoteHub` 可注入的連線啟動器，測試中不執行 ssh。
- 不含：Linux、Intel Mac、遠端 launchd 自動啟動。

## Definition of Done

- [x] ADR-0057（Accepted）與 ADR 索引。
- [x] 單元測試：`wells_core::remote_install::tests`（平台解析、拒絕 Linux／Intel、標頭只含驗證過的欄位、固定單行指令不含單引號與 `!`、ssh argv 不含使用者字串、安裝輸出解析、`remote_wells_bin` 驗證、結束碼與 stderr 的錯誤分類）；`machines::state::tests`（Install／Update 動作、確認文字、安裝中擋下建立）。
- [x] 整合測試：`wells-core/tests/remote_install.rs`（全新安裝與啟動、登錄 `remote_wells_bin`／`remote_socket`、SHA-256 不符不留檔、傳輸中斷不留檔、Linux／Intel 在複製前拒絕且腳本本身也拒絕、重新安裝以 rename 原子替換並在相同 SHA-256 時不重送）；`wells-cli/tests/machine_install_cli.rs`（沒有 `--yes` 不執行 ssh、真的 `wells` 安裝到假遠端並啟動 daemon 後 `machine check` 為 compatible、`machine upgrade` 沒有 `--upgrade-cmd` 走內建路徑、`--force` 重新啟動 daemon）。
- [x] GPUI 測試：`ui::spaces::install_tests`（先確認 → 進度 → 可以建立 Space、取消不複製、失敗說明原因；已登錄遠端 Space 的 GUI 測試不執行 ssh）；`ui::settings::machines_tests`（版本較舊顯示 Update 並以 restart 模式安裝、開啟 Machines 頁面時檢查 Space 使用中的機器）。
- [x] pre-commit（fmt、clippy、unit、integration）通過。

## 已知限制

- 只支援 Apple Silicon macOS；Linux、Intel Mac 會被拒絕。
- 遠端重開機後 daemon 不會自動啟動，需要再按一次 Install Wells。
- Update 會重新啟動遠端 daemon，正在遠端執行的 session 會結束。
- 未在真實遠端主機上手動驗證（測試只用假的 `ssh`）。
