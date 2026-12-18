# F41 — 桌面自動化與診斷

- **Status**: `done`
- **Dependencies**: F33, F35

## Definition of Done

- [x] CLI 列舉與執行 UI 動作、查詢選取狀態、定位視窗和錯誤
- [x] 提供使用者主動觸發的截圖及遮蔽選項，未開啟視窗時明確報錯
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## 驗收結果

- **ADR**：審查 ADR-0016（GUI 回歸與 Metal 截圖）、ADR-0019（動作註冊表）、ADR-0027（發行）、ADR-0028（關閉即終止）、ADR-0030（共享版面、多個 App 程序）後新增 [ADR-0031](../docs/adr/ADR-0031-desktop-control-endpoint.md)，並登錄於 `docs/adr/README.md`。
- **Protocol**（`crates/wells-protocol/src/desktop.rs`）：`desktop.ping|windows|state|actions|run_action|capture|diagnostics` 與錯誤碼 `-32020`～`-32026`；不列入 daemon 的 OpenRPC `ALL_METHODS`。
- **端點**（`crates/wells-core/src/desktop_control.rs`）：每個 App 程序一個 `desktop-<pid>.sock`（`0600`、`getpeereid` 同 uid）、stale socket 掃描與清除、視窗 hub、5 秒回覆逾時、阻塞式 NDJSON client。
- **App**：`desktop_actions`（動作可用性與參數驗證）、`desktop_diagnostics`（最近 50 筆狀態／錯誤）、`ui/desktop_control.rs`（主執行緒作答、遮蔽區域記錄、原生 `windowNumber`）；`main.rs` 啟動端點並在結束時刪除。
- **CLI**：`wells desktop windows|state|actions [--available]|run <id> [-p K=V]|screenshot <path.png> [--redact]|diagnose`，皆支援 `--json`，`--window ID|PID:ID`；結束碼 3＝App 未執行、4＝沒有開啟的視窗、1＝其他錯誤。
- **實際執行**（2026-12-19，`main`）：
  - `cargo fmt --all -- --check`：通過
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過，0 警告
  - `cargo test --workspace`：744 passed，0 failed
  - 新增單元測試：protocol `desktop` 4、core `desktop_control` 10、app `desktop_actions` 7、`desktop_diagnostics` 3、GPUI headless `ui::desktop_control_tests` 6、cli `desktop` 6、`desktop_capture` 5
  - `cargo test -p wells-cli --test desktop_cli`（TestSandbox，真實 `DesktopControlServer` ＋ `wells` binary）6/6 通過：未執行與 stale socket（exit 3、不刪除他人檔案）、App 執行但無視窗（`windows`／`state`／`screenshot` 皆 exit 4 且不產生檔案）、windows／state／actions、run 與錯誤碼對應、截圖與遮蔽像素驗證、擷取失敗不留檔、diagnose。
- **實機驗證**（隔離的 `HOME`／`WELLS_SOCKET`／`WELLS_STATE_DIR`，`cargo run` 產物 `target/debug/wells-app`，只結束自己啟動的 App 與 daemon）：
  - 啟動後出現 `desktop-<pid>.sock`（`srw-------`）。`wells desktop windows` 列出 `23008:4294967297 … 1280x820 All Tab 1 wells`；`state` 顯示 terminal、Space `All`、Tab 1、daemon connected。
  - `run pane.split_right` → `2 pane(s)`；`run tab.rename -p title=F41` → `status: Renamed tab to F41`；`run tab.select_5` → `the active Space has only 1 tab(s)`（exit 1）；`run nope.action` → `unknown action`（exit 1）；`run space.new` → `missing required parameter`（exit 1）；`run app.settings` 後 `run pane.split_down` → `close the open Settings first`，`state` 的 overlays 為 `settings`。
  - `diagnose` 列出 live socket、App 版本、daemon connected 與最近狀態列（Connected／Spawned／Renamed）。
  - `screenshot --redact` 在此執行環境回報 `screencapture could not capture window 3925 … grant Screen Recording permission`（exit 1，未留下檔案）；以 CoreGraphics 確認 3925 正是該 App 的 1280×820 視窗，且同環境 `screencapture` 擷取整個螢幕也失敗，原因是終端機沒有螢幕錄製權限。遮蔽後的像素結果由 TestSandbox 測試驗證。
  - 以 SIGTERM 結束 App 後 `state` → `Wells.app is not running … (1 stale desktop socket(s) ignored)`（exit 3），`diagnose` 標示該 socket 為 stale；重新啟動 App 時記錄 `removed stale desktop socket …` 並建立新的 socket。
- **未納入**：遮蔽以區塊為單位（側欄與分頁列不遮蔽）；需要螢幕錄製權限的實機截圖成功路徑待在有權限的終端機上確認。
