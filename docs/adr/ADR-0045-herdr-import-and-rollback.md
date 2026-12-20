# ADR-0045: 從 Herdr 匯入：預設唯讀的計畫、不覆寫的套用、日誌與備份回退（F51）

- **Status**: Accepted
- **Date**: 2026-12-21
- **Related Features**: `F51`, `F36`, `F40`, `F42`, `F50`, `F61`
- **Related ADRs**: ADR-0017、ADR-0019、ADR-0020、ADR-0029、ADR-0030、ADR-0032、ADR-0041

## Context
F51 要讓使用者把 Herdr（herdr-core `hc` 與 herdr-app）的 Space、範本、設定與快捷鍵搬到 Wells，並能回到原狀。限制：

- 不能改動 Herdr 的任何檔案；活體終端（PTY）不能搬移，計畫必須明說。
- 不能默默覆寫 Wells 既有的範本、偏好或快捷鍵。
- 必須能「只撤銷上一次套用做的事」，而且使用者之後自己改過的檔案不能被回退蓋掉。
- 開發與測試時不能讀使用者真實的 `~/.config/herdr-core`、`~/.config/herdr-app` 或 Herdr 狀態，也不能執行會改變狀態的 `hc`／`herdr-app` 指令。格式只能從 `hc --help`、`hc --skill`、`herdr-app --help`、`herdr-app --skill`、`herdr-app commands`（離線列出指令，`HERDR_APP_HOME` 指向空目錄）與 App binary 內嵌的安裝指南字串得知。

### 查得的 Herdr 格式與把握程度
| 來源 | 格式 | 把握 |
| --- | --- | --- |
| `~/.config/herdr-core/config.toml` | TOML 頂層鍵：`notes`（bool）、`notes_quiet`、`draft_wait`（秒）、`shell`（字串陣列）、`restore_screen`（bool）、`wait_timeout`（秒）；TUI 另有 `[worktrees] directory` | 鍵名與型別高（`hc --help`／`hc --skill` 明列），完整鍵集合中 |
| `~/.config/herdr-core/templates/<name>.md` | Markdown＋frontmatter：`name`、`description`、`command`（含模型的一行指令字串），本文為指示 | 高（`hc --skill` 明列）；frontmatter 的 YAML 細節（區塊字串、其他鍵）中 |
| `~/.config/herdr-app/settings.json`（`HERDR_APP_HOME`） | JSON：`zoom`、`sounds {enabled, done, blocked}`、`font`、`font_size`、`font_weight`、`ui_font`、`theme`、`colors`、`appearance`、`updates`、`worktrees`、`layouts`、`terminal_*` 等 | 高（內嵌指南「The person: settings.json」） |
| `~/.config/herdr-app/keys.json` | JSON 物件：區段 `global`、`terminal`、`layout:<name>`、`mod:<name>`；值為 `"cmd-shift-t": "tab.new"`、`"name:value"`、`"send:<text>"`、`"terminal"` 或 `{command, args}` | 高（內嵌指南「Keys: keys.json」） |
| Space | 存在各機器 core 的 `herdr-app` 文件，**沒有 `spaces.json`**；`SpaceInfo {id, name, named, folder, machine, tabs[]}` 由 `herdr-app ls`／mod API 取得 | Space 欄位高；`herdr-app ls` 的實際 JSON 外框未知（不得執行），因此解析器寬鬆 |

## Options Considered
1. **直接複製 Herdr 檔案到 Wells**：格式不同（範本 `command` 是字串、Wells 是 argv；快捷鍵語法與動作 id 不同），且無法回退。
2. **一次寫入、以時間戳備份整個 `~/.config/wells`**：回退時會蓋掉之後的所有變更，違反「只撤銷上一次套用」。
3. **計畫／套用分離，逐項標示狀態；套用只動被選取的項目，每個寫入記入日誌並保留前後位元組；回退逐項比對後還原**。

## Decision
採用選項 3。

1. **純邏輯在 `wells-core::migrate`**（無 GPUI、無網路）：
   - `sources`：`WELLS_HERDR_CORE_DIR`（預設 `~/.config/herdr-core`）、`WELLS_HERDR_APP_DIR`（預設 `$HERDR_APP_HOME` 或 `~/.config/herdr-app`）、Space 快照檔 `--spaces-from <file>` > `WELLS_HERDR_SPACES_JSON` > `<Wells config dir>/herdr-spaces.json`。Wells 端目標沿用既有覆寫：`WELLS_TEMPLATES_DIR`、`WELLS_PREFERENCES_PATH`、`WELLS_KEYMAP_PATH`、`WELLS_CONFIG_DIR`、`WELLS_STATE_DIR`。
   - 只讀 Herdr：用 `fs::read` 讀檔，從不開啟寫入、不列舉 Herdr 目錄以外的路徑，也不執行 `hc`／`herdr-app`。Space 需要使用者自己執行唯讀的 `herdr-app ls > herdr-spaces.json` 後提供檔案。
   - 計畫項目 `{group, key, status, reason, source, target}`，`group` 為 `spaces|templates|settings|keys`，`status` 為 `import|already_present|conflict|unsupported`。計畫一律附上「活體終端不會搬移」的說明；含終端的 Space 另在原因中寫出留在 Herdr 的數量。
2. **對應規則**：
   - **config.toml**：`notes = true` → already present（Wells 預設通知父工作）；`notes = false`、`notes_quiet`、`draft_wait`、`shell`、`restore_screen`、`wait_timeout`、`[worktrees]` 與未知鍵 → unsupported，附上 Wells 的對應做法（`wells parent-notify --off`、`wells deliver --timeout-ms`、`wells run -- <shell>`、`wells run --preserve`、`wells wait --timeout`）。Wells 沒有這些全域設定，F51 不新增。
   - **範本**：以 `shlex` 把 `command` 拆成 argv；開頭的 `VAR=value` 轉為 `/usr/bin/env VAR=value …`；含 `|`、`;`、`&`、`$`、反引號、重導向等 shell 語法則 unsupported。輸出 Wells Markdown 範本（`name`、`description`、`command` 區塊清單、本文），寫入前以 `parse_markdown_template` 往返驗證。首訊息沿用 Wells `arg` 模式（指示＋任務作為最後一個參數，與 Herdr 的 Claude 用法一致）。未知 frontmatter 鍵列在原因中並捨棄。同名 Wells 範本內容相同 → already present，不同 → conflict。
   - **settings.json** → Wells `preferences.json`：`font` → `font_family`、`font_size`（10–24）→ `font_size_px`、`sounds.enabled` → `sound_enabled`；其他鍵（縮放、主題、色彩、行高與欄寬比例、捲動速度、更新、worktree 目錄、自訂音效…）尺度或概念不同，unsupported 並指向 Settings 或 `wells update policy`。合併到既有檔案的 `preferences` 物件，保留其他欄位；檔案無法解析時整組 conflict 且不可覆寫。
   - **keys.json** → Wells `keymap.json` `bindings`：只轉 `global` 與 `terminal` 區段中能對應到 Wells 動作的指令（`tab.new`、`space.new`、`pane.split:right|down`、`pane.zoom`、`pane.close`、`pane.go:<dir>`、`tab.close|rename|next|prev`、`tab.select:1..9`、`agent.next|prev`、`terminal.search`、`app.settings|palette|zoom_in|zoom_out|zoom_reset|hide|hide_others`）。按鍵語法 `cmd-shift-t` 轉為 `cmd+shift+t`，只接受 Wells 能解析的按鍵；`layout:`／`mod:` 區段、`send:`、`terminal`、物件形式與其他指令 unsupported。Wells 每個動作只存一個覆寫：同一動作的第二個按鍵 unsupported；既有覆寫相同 → already present，不同 → conflict。與其他 Wells 預設按鍵的碰撞由 App 載入時既有的 `detect_keymap_conflicts` 提示。
   - **Space** → 透過 daemon 的 `layout.get`／`layout.update`（ADR-0030）新增 `{id, name, default_cwd, tabs:[一個空窗格]}`。Space／分頁／窗格 id 取一個文件中未出現的隨機 20-bit tag 命名空間，避免與任何客戶端衝突。同資料夾的本機 Space 已存在 → already present；遠端機器上的 Space unsupported（請先 `wells machine` 設定後手動建立）；未命名的 Herdr Space 以資料夾名稱為名。daemon 沒有共享文件（revision 0）時拒絕：App 第一次連上時會以「base 未知」採用對方文件，可能丟掉本機沒有 session 的 Space，因此要求先開過一次 Wells.app。daemon 未執行時計畫標示 unsupported 並說明。
3. **套用**（`wells migrate herdr --apply [--only …] [--overwrite]`）：
   - 只套用 `import` 項目；`--overwrite` 才把可覆寫的 conflict 轉為覆寫。同一目標檔的多個項目合併成一次寫入。
   - 每次套用建立 `<state_dir>/migrate/herdr/<apply-id>/`，內含 `journal.json` 與 `files/<n>.before`／`<n>.after`；檔案先寫 `.tmp` 再 rename，日誌在每個寫入後原子更新。Space 套用記錄新增的 Space id。
   - 計畫與套用都不寫 Herdr 目錄；整合測試以雜湊驗證 Herdr 目錄位元組不變。
4. **回退**（`wells migrate rollback [--force]`）：取最近一次未回退的日誌，逐項處理：目前內容等於 `.after` → 還原 `.before`（原本不存在則刪除）；已被改過 → 保留並回報，`--force` 才強制還原。Space：只移除仍存在、且沒有掛載任何 session 的匯入 Space；有 session 的保留並回報。完成後日誌標記 `rolled_back_at`，再次回退會處理更早的一次。
5. **App**：Settings › Workspace 新增「Import from Herdr…」區段，顯示同一份計畫（每組一個勾選框、各項狀態與原因、覆寫開關），Apply 與 Undo 都要再按一次 Confirm。桌面動作 `migrate.herdr_preview`（打開並重新整理計畫）、`migrate.herdr_apply` 與 `migrate.rollback`（只打開 App 內的確認，從 `wells desktop run` 永遠不會直接寫入），與 ADR-0039／ADR-0043 的遠端與破壞性動作一致。
6. **文件**：`docs/herdr-migration.md` 新增遷移列；`docs/herdr-acceptance.md` 是使用者在自己機器上執行的檢查表（dry-run、apply、使用一段時間、rollback、記錄結果）。實機驗收結果由使用者填寫，本 ADR 不宣稱已完成。

## Consequences
- **Positive**：預設只看不寫；衝突不會被默默覆寫；回退只撤銷上一次套用、且不會蓋掉之後的手動修改；Space 經由既有共享版面協定寫入，開著的 App 會自動合併。
- **Trade-offs / Risks**：
  - `herdr-app ls` 的 JSON 外框未經實機確認：解析器接受頂層陣列、`{spaces:[…]}` 或巢狀的 `spaces` 陣列，並以 `folder` 欄位辨識 Space；格式不符時整組 unsupported 並附錯誤，不猜測。
  - Herdr 範本 frontmatter 只處理單行與 `|`／`>` 區塊字串，其他 YAML 形式回報為 unsupported。
  - config.toml 與多數 App 設定沒有 Wells 對應，計畫中多為 unsupported；這是如實回報，不是遺漏。
  - 快捷鍵與 Wells 其他動作預設按鍵的碰撞只在 App 載入時提示，CLI 計畫看不到。
  - 回退後 App 若在斷線期間編輯過已匯入的 Space，三方合併可能把它加回；有 session 的 Space 一律保留。
- **Verification**：
  - Unit tests（`wells-core::migrate`）：config.toml 各鍵與無效 TOML、範本 frontmatter（區塊字串、未知鍵、引號、空命令、shell 語法、環境變數前綴、名稱不合法、往返驗證、同名相同／不同）、settings.json 對應與範圍、keys.json 按鍵語法與指令對應（區段、`send:`、物件、同動作多鍵、既有覆寫）、Space 解析（三種外框、遠端、重複資料夾、未命名、無文件）、id 命名空間不碰撞、計畫統計、套用合併與日誌、回退（還原、刪除新檔、已修改保留、`--force`、有 session 的 Space 保留、重複回退）。
  - `wells-app` 測試：核心能產生的每個 Wells 動作 id 都存在於 `ActionRegistry`、每個按鍵字串都能被 `KeyChord::parse` 解析；`migrate.*` 動作只打開確認。
  - `TestSandbox`（`crates/wells-cli/tests/migrate_cli.rs`）：沙箱 daemon 上 dry-run 不寫任何檔案；apply 寫入範本、偏好、快捷鍵與 Space 後 rollback 逐位元組還原且 Space 移除；衝突不覆寫、`--overwrite` 保留備份；Herdr 目錄前後雜湊相同；daemon 沒有共享文件時拒絕 Space。
