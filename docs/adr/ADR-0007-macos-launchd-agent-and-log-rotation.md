# ADR-0007: macOS `launchd` LaunchAgent 管理與 Copy-Truncate 日誌輪替

- **Status**: Accepted
- **Date**: 2026-12-10
- **Related Features**: `F09`

## Context
`wells-core` 目前只能透過 `wells server start`（re-exec + `process_group(0)` detach）或 CLI autostart 啟動。登入後若沒有任何 CLI 呼叫，daemon 不會存在，`Wells.app`（F13）與無 TTY hooks 會遇到冷啟動延遲或連線失敗。

daemon 的 stdout/stderr 由啟動方以 `O_APPEND` 開檔後導向 `~/Library/Logs/wells/daemon.log`（detached 模式由 `spawn_detached_daemon` 開檔；launchd 模式由 `StandardOutPath` 開檔）。目前沒有任何大小上限，長時間執行可能持續累積。

## Options Considered
1. **LaunchAgent 使用 `KeepAlive = true`**：
   - 缺點：`wells server stop` 正常結束後 launchd 會立即重啟，導致 stop 語意失效。
2. **LaunchAgent 使用 `KeepAlive = { SuccessfulExit = false }`（採用）**：
   - 優點：正常關閉（exit 0）保持停止；crash / 非零退出由 launchd 自動拉起。
3. **日誌輪替：rename-based（`daemon.log` → `daemon.log.1`）**：
   - 缺點：fd 由外部（launchd / spawner）持有，rename 後 daemon 仍寫入已改名檔案，無法真正輪替。
4. **日誌輪替：daemon 內 copy-truncate（採用）**：
   - 優點：不需改變現有 stdout/stderr 導向管線；`O_APPEND` 寫入在 truncate 後自動從新檔尾開始；detached 與 launchd 兩種模式一致。
   - 缺點：copy 與 truncate 之間的極短窗口可能遺失少量行；daemon 日誌量低，可接受。
5. **引入 `tracing-appender` / `flexi_logger` 等外部日誌框架**：
   - 缺點：新增依賴且需改寫 fd 管線，對目前低日誌量不划算。

## Decision
1. **Plist 產生（純函式，`wells-core::launchd`）**：
   - Label：`dev.wells.daemon`；預設路徑 `~/Library/LaunchAgents/dev.wells.daemon.plist`（可由 `--plist-path` 覆寫）。
   - `ProgramArguments`：`[<current_exe 絕對路徑>, "server", "run", "--foreground", "--launchd"]`。
   - `RunAtLoad = true`、`KeepAlive = { SuccessfulExit = false }`、`ProcessType = Background`。
   - `EnvironmentVariables`：寫入解析後的 `WELLS_SOCKET`、`WELLS_STATE_DIR`、`WELLS_LOG_DIR`，確保與 CLI 預設路徑一致。
   - `EnvironmentVariables` 另於安裝時擷取安裝程序的 `PATH`、`LANG`，以及有設定時的 `LC_ALL` / `LC_CTYPE`（空白值視為未設定）：launchd 預設僅提供 `/usr/bin:/bin:/usr/sbin:/sbin`，daemon 衍生的 session（如 `/opt/homebrew/bin` 下的 coding agent）會找不到執行檔。若安裝時 `PATH` 未設定或為空，改寫入具名常數預設值 `/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin`。擷取結果以輸入結構（`LaunchdEnv`）傳入 plist 產生函式，產生器本身保持純函式、不讀取 `std::env`。
   - `StandardOutPath` / `StandardErrorPath`：`<log_dir>/daemon.log`。
   - 所有字串值皆經 XML 跳脫（`& < > " '`）。
2. **CLI**：
   - `wells server install-launchd [--plist-path PATH] [--dry-run] [--json]`：先建立 `<log_dir>`（launchd 無法開啟不存在目錄中的 `StandardOutPath`，job 會啟動失敗），寫入 plist 後執行 `launchctl bootstrap gui/<uid> <plist>`；`--dry-run` 僅輸出 plist 內容，不寫檔、不呼叫 `launchctl`。若同 Label 已載入，先 `bootout` 再 `bootstrap`（冪等）。
   - `wells server uninstall-launchd [--plist-path PATH] [--dry-run] [--json]`：`launchctl bootout gui/<uid>/dev.wells.daemon`（未載入視為成功）並刪除 plist。
   - `launchctl` 執行檔路徑可由環境變數 `WELLS_LAUNCHCTL` 覆寫，供 integration test 注入 stub，測試永不觸碰真實使用者 launchd domain。
   - 隱藏旗標 `wells server run --launchd`：僅供 LaunchAgent 使用。若綁定 socket 時發現已有存活 daemon（`DaemonAlreadyRunning`，例如使用者先以 `wells server start` 手動啟動），將既有訊息寫入 stderr 後以 **exit 0** 結束，避免 `KeepAlive = { SuccessfulExit = false }` 每約 10 秒反覆重啟形成迴圈。未帶 `--launchd` 時行為不變（仍以非零碼退出）。
     - Trade-off：此時 launchd 視該 job 為正常結束；若之後手動啟動的 daemon 結束或崩潰，launchd 不會自動拉起，需等到下次登入或重新執行 `install-launchd`（期間 CLI autostart 仍可啟動 daemon）。
3. **日誌輪替（`wells-core::logrotate`）**：
   - 預設門檻 10 MiB、保留 3 份（`daemon.log.1`～`daemon.log.3`）。
   - daemon 啟動時與每 60 秒由背景 task 檢查一次；檔案大小**嚴格大於**門檻（`size > threshold`，恰等於 10 MiB 不輪替）即執行 copy-truncate（`.2→.3`、`.1→.2`、copy `daemon.log→.1`、truncate `daemon.log`）。
   - 輪替錯誤寫入 stderr 並繼續運行，不得導致 daemon 退出。

## Consequences
- **Positive**: 登入即有 daemon 常駐，Wells.app 與 hooks 不再依賴 autostart；日誌磁碟使用量有上限（約 40 MiB）；無新增外部依賴。
- **Trade-offs / Risks**: copy-truncate 可能遺失輪替瞬間的少量輸出；`launchctl` 行為僅能在真實 macOS 上驗證，CI 以 stub 與 `plutil -lint` 驗證契約。
- **Verification**:
  - Unit tests：plist XML 結構、參數順序、環境變數、XML 跳脫；輪替門檻判定、檔案位移順序、保留數上限（使用暫存目錄）。
  - Integration tests：`install-launchd --dry-run` 與 `--plist-path` 輸出經 `plutil -lint` 驗證；以 `WELLS_LAUNCHCTL` stub 驗證 bootstrap/bootout 呼叫參數與 uninstall 清理。
