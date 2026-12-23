# ADR-0057: 經 SSH 在遠端 Mac 安裝／更新 Wells（F79）

- **Status**: Accepted（延伸 [ADR-0024](./ADR-0024-remote-machine-management.md)、[ADR-0056](./ADR-0056-space-machine-picker-and-remote-folder-listing.md)；修訂 `wells machine upgrade` 的預設行為）
- **Date**: 2026-12-23
- **Related Features**: `F79`（延伸 F43、F76、F78）

## Context

F78 在遠端沒有可用的 Wells daemon 時擋下 Space 建立，只顯示「先在 X 安裝 Wells，再執行 `wells machine upgrade <alias>`」。使用者以為 Wells 會「直接 ssh 進去」就好；手動在遠端安裝 Wells 是主要阻力。使用者的遠端都是 Apple Silicon Mac，與本機同架構。

既有狀況：

- `wells machine upgrade` 預設只在遠端跑 `wells server stop && wells server start`，前提是遠端 PATH 上已經有 `wells`。
- 非互動 `ssh host cmd` 的 PATH 通常不含 `~/.local/bin`；相容性檢查與 `transport stdio` 都直接呼叫 `wells`。
- 登錄檔的預設 `remote_socket` 是 `/tmp/wells/daemon.sock`，但遠端 daemon 的預設 socket 是 `/tmp/wells-<uid>/daemon.sock`，兩者不一致。
- App 的輪詢迴圈會呼叫 `reconcile_remote_links`；只要某個 Space 的機器已登錄，就會啟動真的 ssh tunnel。F78 的 GUI 測試只是靠小心的設定避開。

限制：不能用 sudo、不能碰遠端系統目錄、不能把使用者可控的字串拼進遠端 shell 指令（遠端登入 shell 可能是 bash、zsh、fish、csh）、不能停用 `StrictHostKeyChecking`、不能在使用者不知情下安裝。

## Options Considered

1. **在遠端下載官方 release**：遠端要能連外、需要 release feed 與簽章驗證，而且版本未必和本機 App 相同。捨棄。
2. **`scp`／SFTP 上傳後再 ssh 執行安裝指令**：多一個依賴與兩段連線，目的路徑要進命令列。捨棄。
3. **單一 ssh 連線執行固定 `sh` 腳本，執行檔從 stdin 串流（採用）**：沿用 `build_ssh_exec_spec`（`BatchMode=yes`、`StrictHostKeyChecking=yes`、登錄檔中的 port／`-J`／`-i`），指令字串是常數，所有變數都在 stdin 的標頭裡，本機先驗證格式。
4. **安裝到 `/usr/local/bin`**：需要 sudo 或改系統目錄權限。捨棄。

## Decision

### 來源執行檔

- App 使用 `resolve_wells_cli_binary()`（`Wells.app/Contents/MacOS/wells`，或 `current_exe` 同目錄的 `wells`）；CLI 使用 `current_exe`。必須是存在的絕對路徑檔案。
- 安裝前在本機執行 `<binary> --version`，版本必須等於本程式的 `BINARY_VERSION`，確保送出的就是目前執行中的 build；再計算 SHA-256 與大小（`files::hash_file_sha256`）。

### 遠端步驟（`wells_core::remote_install`）

1. **探測**：固定指令 `REMOTE_PROBE_COMMAND`，輸出 `WELLS-PLATFORM <uname -s> <uname -m>`、`WELLS-HOME <$HOME>`，以及既有 `~/.local/bin/wells` 的 SHA-256（若存在）。不是 `Darwin arm64` 就拒絕，錯誤訊息明確說明目前只支援 Apple Silicon macOS。
2. **安裝**：固定指令 `REMOTE_INSTALL_COMMAND`。stdin 第一行是標頭 `WELLS-INSTALL 1 <sha256> <size> <start|restart> <upload|keep>`，標頭在本機產生並驗證（64 位小寫十六進位、純數字、列舉值）。`upload` 時標頭後面接著整個執行檔；遠端已是同一個 SHA-256 時用 `keep`，不重送。
   - 腳本再檢查一次 `Darwin arm64`，`umask 022`，建立 `~/.local/bin`，寫到同目錄暫存檔 `.wells-install.<pid>`，比對大小與 `shasum -a 256`，`chmod 755`，移除 `com.apple.quarantine`，最後 `mv -f` 原子替換成 `~/.local/bin/wells`。任何失敗或中斷由 `trap` 刪除暫存檔，不留下半個檔案；正在執行的舊 daemon 仍持有舊 inode。
   - 之後 `restart` 先 `server stop`，再 `server start`（冪等）。成功時輸出 `WELLS-INSTALLED <絕對路徑>` 與 `WELLS-SOCKET <socket>`（`$WELLS_SOCKET`，否則 `/tmp/wells-<uid>/daemon.sock`，與 `RuntimePaths` 預設相同）。
   - 結束碼對應錯誤分類：64 標頭錯誤、70 平台不支援、73 無法建立目錄或檔案（權限）、74 寫入失敗（stderr 含 `No space left`／`Disk quota` 時歸為磁碟已滿）、75 大小不符（傳輸中斷）、76 SHA-256 不符、77 chmod／rename 失敗（權限）、78 daemon 無法啟動。ssh 本身的失敗沿用 `classify_ssh_failure`（離線、需要登入、主機金鑰變更、逾時、取消）。
   - 腳本是單行、不含單引號、`!`，在 POSIX sh、fish、csh 的單引號內都原樣保留（與 ADR-0056 相同的做法）。
3. **登錄**：`MachineConfig` 新增選填欄位 `remote_wells_bin`，記錄遠端回報的絕對路徑（只接受 `[A-Za-z0-9/._+-]` 的絕對路徑，否則退回相對於登入目錄的 `.local/bin/wells`）；`remote_socket` 改成遠端回報的 socket。之後的相容性檢查（`<remote_wells_bin> --version`）與 `transport stdio` 都使用這個路徑，不再依賴遠端 PATH。舊登錄檔沒有這個欄位時行為不變。
4. **驗證**：停掉舊的本機 tunnel，再跑既有的 `check_machine_compatibility`；結果必須是 `Compatible` 才算成功。

### 介面與同意

- **CLI**：`wells machine install <alias> [--yes] [--dry-run] [--json]`。沒有 `--yes` 時在 TTY 問一次（顯示機器、主機與 `~/.local/bin/wells`）；非 TTY 又沒有 `--yes` 就拒絕。`wells machine upgrade <alias>` 沒有 `--upgrade-cmd` 時改走同一條內建安裝路徑（`restart` 模式，已相容且沒有 `--force` 時不動作），有 `--upgrade-cmd` 時維持舊行為。
- **App**：New Space 的「沒有 Wells」狀態與 Settings › Machines 都提供 **Install Wells**（未安裝或沒在執行）／**Update**（版本不同或協議不相容）。點下去先顯示一次確認，說明機器、目的路徑，Update 另外說明會重新啟動遠端 daemon；確認後顯示進度（檢查平台 → 上傳 → 驗證 → 啟動 → 檢查相容性）與分類過的錯誤。成功後機器狀態重新檢查，New Space 可以直接建立。絕不自動安裝。
- 本機更新後（F76），Settings › Machines 依最近一次相容性結果對版本較舊的機器顯示 Update，沿用同一條路徑。

### 測試接縫與隔離

- `MachineOps` 新增 `install`；App 的 `SystemMachineOps` 呼叫 core，GUI 測試用假的實作。
- `RemoteHub` 改為透過可注入的 `LinkStarter` 建立遠端連線。`#[cfg(test)]` 下的預設 starter 一律不啟動 backend（狀態為「測試中不連線」），GUI 測試即使登錄了遠端機器、輪詢迴圈呼叫 `reconcile_remote_links`，也不會執行 ssh。
- 整合測試只用 `TestSandbox` 與 `FakeSsh`（`config.ssh_bin` 指向假 `ssh`，在本機以 `/bin/sh` 執行固定腳本，`HOME` 指向沙盒裡的假遠端家目錄）。`FakeSsh` 新增以使用者名稱選擇的假 `uname`（`linux@`、`intel@`）與額外環境變數。

## Consequences

- **Positive**：只要 SSH 能登入，就能在 App 或 CLI 一步完成遠端安裝與更新，版本一定和本機相同；不需要 sudo、scp 或遠端連外；中斷或驗證失敗不會留下半個執行檔。
- **Trade-offs / Risks**：只支援 macOS arm64；Linux 與 Intel Mac 需要另外的建置產物，列為未來工作。每次安裝傳送整個執行檔（數十 MB），慢速連線會花一些時間（已相同時不重送）。遠端重開機後 daemon 不會自動啟動（沒有安裝 launchd 服務），需要再按一次 Install／Start。Update 會重新啟動遠端 daemon。
- **Verification**：單元測試涵蓋平台輸出解析、標頭產生與驗證、固定指令不含使用者字串與單引號、結束碼與 stderr 的錯誤分類、`remote_wells_bin` 驗證。整合測試以 `FakeSsh` 驗證：全新安裝後檔案與權限正確、SHA-256 不符時不留任何檔案、Linux／Intel 拒絕且不寫檔、重新安裝以 rename 原子替換、相同 SHA-256 不重送；CLI 以真的 `wells` 執行檔安裝到假遠端並啟動 daemon，之後相容性檢查為 `compatible`。GUI 測試涵蓋確認 → 進度 → 可以建立 Space，以及已登錄遠端機器的 Space 在 GUI 測試中不會執行 ssh。
