# ADR-0056: New Space 的機器選擇、遠端資料夾瀏覽與 App 內機器管理（F78）

- **Status**: Accepted（延伸 [ADR-0024](./ADR-0024-remote-machine-management.md)、[ADR-0033](./ADR-0033-remote-spaces-and-reattach.md)）
- **Date**: 2026-12-23
- **Related Features**: `F78`（延伸 F43、F44）

## Context

New Space 對話框的欄位順序是 Folder → Name → Machine Alias，Machine 是要使用者自己打的別名，預設文字還寫著 `local`。使用者回報：

- 沒有地方填 IP／主機；遠端機器只能先在終端機跑 `wells machine add`，App 裡完全沒有新增或管理機器的介面。
- 遠端機器不知道該填哪個資料夾；資料夾欄位沒有任何 `ls`／瀏覽功能。
- 遠端沒有裝 Wells（或 daemon 版本不相容）時，仍然會建立一個永遠連不上的 Space。

現有後端（ADR-0024）已經有 `MachineRegistry`、`parse_ssh_config`／`discover_ssh_hosts`、`login_machine` + `classify_ssh_failure`、`check_machine_compatibility`、`rename`、非破壞性 `rm`。缺的是：目錄列表 API（本機與遠端皆無）以及 App 端的介面。

限制：

- 不能停用 `StrictHostKeyChecking`；不能把使用者輸入的路徑拼進遠端 shell 指令（遠端登入 shell 可能是 bash、zsh、fish 或 csh）。
- 遠端可能還沒裝 Wells，瀏覽資料夾不能依賴遠端 daemon。
- 列表與連線檢查不能卡住 UI 執行緒；輸入很快時要丟掉過期結果。
- 測試不能連真的主機、不能讀使用者的 `~/.ssh`、`~/.config`、`~/Library/Application Support/wells`。

## Options Considered

1. **透過遠端 daemon 新增 `fs.list` RPC**：協議乾淨，但遠端沒裝 Wells 或版本舊時完全無法瀏覽，正好是最需要瀏覽的情況。
2. **SFTP（`ssh -s sftp`）**：不經過 shell，但要在 App 內實作 SFTP 協議或新增依賴，成本高。
3. **用一般 `ssh` 執行固定的 POSIX `sh` 腳本，路徑從 stdin 傳入（採用）**：只需要遠端有 `/bin/sh`；指令字串是常數，使用者輸入完全不進入命令列，沒有注入問題，也不受登入 shell 種類影響。
4. **把路徑以單引號跳脫後拼進指令**：可行，但 fish 的單引號跳脫規則與 POSIX 不同，正確性取決於遠端登入 shell，捨棄。

## Decision

### 資料夾列表（`wells_core::dir_listing`）

- `DirListing { dir, entries, truncated }`：`dir` 是解析後的絕對路徑（遠端為 `cd -P` 後的 `$PWD`），`entries` 只包含子資料夾名稱，不分大小寫排序，最多 `MAX_DIR_ENTRIES` 筆。
- **本機**：`list_local_dirs` 直接讀檔案系統（`read_dir`，跟隨 symlink 判斷是否為資料夾）。
- **遠端**：`build_remote_list_spec(config, timeout)` 以既有 `build_ssh_exec_spec(config, interactive=false, …)` 組出指令，因此一定帶 `BatchMode=yes`、`StrictHostKeyChecking=yes`、`ConnectTimeout`，並沿用登錄檔中的 host、user、port、`extra_ssh_args`（`-i` identity、`-J` ProxyJump）。遠端指令只有一個固定字串 `REMOTE_LIST_COMMAND`：`sh -c '<固定腳本>'`，腳本內沒有單引號、反斜線跳脫或 `!`，在 POSIX shell、fish、csh 的單引號內都原樣保留。
- 路徑經 stdin 傳一行：空字串代表遠端家目錄，否則必須是絕對路徑；含 NUL、`\n`、`\r` 的路徑在本機就拒絕。腳本 `IFS= read -r d`、`cd -P -- "$d"`，失敗以 exit 3 回報；成功時第一行輸出 `WELLS-DIR <絕對路徑>`，之後每行一個子資料夾名稱。`parse_remote_listing` 驗證標頭、略過 `.`／`..`、含控制字元的名稱。
- `list_remote_dirs` 以 `process_group(0)` 執行，有逾時與取消（`watch` channel），逾時或取消時 `killpg` SIGTERM → SIGKILL，不留孤兒。失敗以 `classify_ssh_failure` 分類；exit 3 回報「無法開啟該資料夾」。

### New Space 對話框

- 欄位順序 **Machine → Folder → Name**，移除 `local` 預設字樣。
- **Machine 選擇器**（`MachineChoice` 純模型）：`This Mac`、已登錄機器（顯示連線狀態點）、`~/.ssh/config` 中尚未登錄的主機（以別名或 `user@host:port` 去重）、`Add machine…`。選擇 SSH config 主機時以 `SshConfigHost::to_machine_config` 登錄（與 `wells machine add --from-ssh` 相同）。`Add machine…` 展開 Host/IP、User、Port、Alias 欄位，驗證走 `MachineConfig::new` + `default_local_socket_for_alias` + `MachineRegistry::add_for_runtime`，與 `wells machine add` 相同。
- 選到遠端機器後先跑 `login_machine`（不建 tunnel）分類為 Connected／Offline／Auth required／Host key changed／Unknown host key；成功後同時開始列出遠端家目錄與 `check_machine_compatibility`。Auth required 與未知主機金鑰提示使用者先在終端機執行一次 `ssh <host>`（或設定金鑰），Host key changed 提示先核對指紋，絕不自動接受金鑰。
- **相容性閘門**：遠端沒有可用的 Wells daemon（`RemoteDaemonOffline`、`IncompatibleProtocol`、`Unreachable`、`HostKeyChanged`）或尚在檢查時，不建立 Space，並顯示下一步（`wells machine upgrade <alias>`，未安裝時先安裝 Wells）。`UpgradeRecommended` 允許建立並提示。本 ADR 不做自動安裝。
- **Folder 欄位**：`FolderBrowser` 純狀態機。輸入分成「上層資料夾 + 前綴」；只有上層資料夾改變才重新列表，前綴在本地篩選。↑↓ 選擇、Enter 進入資料夾、Tab 補完（選取列 > 唯一符合 > 共同前綴）、輸入為 `/` 結尾時 ⌫ 回上一層。`~` 以該機器的家目錄展開（遠端家目錄由第一次列表得知）。列表在背景執行緒執行，150 ms debounce，以 generation 丟棄過期結果並取消上一個遠端請求，錯誤顯示在列表下方。最近使用的資料夾取自同一台機器的既有 Space 與 session 工作目錄。
- **Name** 留白時沿用資料夾最後一段，對話框直接顯示預設值。

### Settings › Machines

列出已登錄機器與狀態（使用中的連線沿用 RemoteHub 狀態，其餘為最近一次測試結果），提供 Test connection、Rename（同步更新使用該別名的 Space）、Remove（與 `wells machine rm` 相同，只移除登錄與本機 tunnel，不動遠端 session）、從 SSH config 匯入、New Space on this machine。

### 測試接縫

所有連線、列表與 tunnel 操作透過 `MachineOps` trait；App 使用 `SystemMachineOps`（每次在背景執行緒建立 current-thread Tokio runtime 呼叫 core 函式），測試注入假實作。`#[cfg(test)]` 下的預設 `MachineCenter` 不讀 SSH config、所有操作回傳「測試中不可用」，確保 GUI 測試不會碰到真實 `~/.ssh` 或網路。

## Consequences

- **Positive**：遠端資料夾不用猜；遠端還沒裝 Wells 時也能瀏覽；不會再建立連不上的 Space；App 內可以完成新增、測試、改名、移除機器。
- **Trade-offs / Risks**：每次換上層資料夾都是一次 SSH 連線（沒有 ControlMaster 時約數百毫秒），以 debounce 與只在上層變更時列表降低次數。名稱含換行的資料夾會被拆成兩列（之後進入時回報錯誤），屬可接受的極端情況。只支援有 POSIX `sh` 的遠端。使用 `transport_command` 的機器仍以 SSH 列表。
- **Verification**：單元測試涵蓋 `FolderBrowser` 狀態機（分段、篩選、補完、進入、回上層、過期結果、`~` 展開）、遠端指令組成（固定指令、選項來自登錄檔、路徑不出現在 argv、拒絕換行與相對路徑）、列表輸出解析、機器選擇器合併去重、新增機器驗證與錯誤分類對應。GPUI 測試以假的 `MachineOps` 走完「選機器 → 瀏覽資料夾 → 建立」、相容性閘門與 Settings › Machines。整合測試以 `TestSandbox` 與 `WELLS_SSH_BIN` 指向的假 `ssh` 腳本，驗證遠端列表以 stdin 收到路徑、含特殊字元的路徑不被執行、逾時不留孤兒，以及新增機器後的連線分類。
