# ADR-0047: 三層 Skill：Wells Skill 拆分、Workflow Skill 與 Wells 管理的自訂 Skill 同步（F68、F69、F70）

- **Status**: Accepted
- **Date**: 2026-12-21
- **Related Features**: `F68`, `F69`, `F70`, `F16`, `F17`, `F36`, `F42`, `F50`, `F58`, `F61`, `F66`
- **Related ADRs**: ADR-0011、ADR-0020、ADR-0032、ADR-0035、ADR-0037、ADR-0038、ADR-0039、ADR-0046

## Context
目前 Wells 只有一份 Skill：`crates/wells-cli/assets/SKILL.md`（492 行），以 `include_str!` 內嵌，由 `wells skill print|install|status` 寫到四個目錄的 `wells/SKILL.md`（`~/.agents/skills`、`~/.claude/skills`、`~/.codex/skills`、`~/.gemini/antigravity/skills`，ADR-0011、ADR-0032）。使用者決定擴充成三層：

1. **Wells Skill**（內建）：教 agent 使用 `wells`。要拆成短的主檔加參考檔（progressive disclosure），並在升級後提醒更新。
2. **Workflow Skill**（內建多 agent 工作流）：平行實作、寫＋審、Bug 調查、Jira 工單到 PR。
3. **Custom Skill**（使用者自己的）：個人與專案 skill 由 Wells 集中管理，同步到各家 agent 的 skills 目錄；自訂 workflow 也放在這裡。

現況與限制：

- `install_skill_targets` 只比對位元組：內容不同就直接覆寫，無法分辨「舊版」與「使用者手改過」；`status` 的 `outdated` 也一樣。拆成多檔後，舊做法會留下過期的參考檔。
- 各 agent 的 skills 目錄裡本來就有使用者手寫的 skill，Wells 不能覆寫或刪除它們。
- Skill 是 agent 會照做的指示。從不信任的倉庫拉下來的專案 skill，若自動同步到全域目錄，等於讓倉庫作者指揮使用者的所有 agent。
- 已有可重用的格式：Team Recipe（`TeamRecipe`，`~/.config/wells/teams/<name>.json`，`wells team up`）與 F36 單一工作範本（`AgentTemplate`，`.wells/templates/<name>.md`，project 優先於 personal）。不能另立平行格式。
- F58 的工單啟動（建立 `<repo>/.worktrees/<KEY>-<slug>`、以 `issue` 範本啟動）在 `wells-app::issues`；建立 PR 只能在 App 的確認面板完成（ADR-0039：`git.create_pr` 從 `wells desktop run` 只會打開確認）。
- 開發與測試不得讀寫使用者真實的 `~/.claude`、`~/.codex`、`~/.config`、`~/.agents`，也不得執行真實的 agent CLI。

## Options Considered

### A. 同步方式
1. **Symlink 到來源**：零複製、來源一改就生效。但 agent 端讀到的內容會隨來源（包括切換分支的專案倉庫）默默改變，繞過信任檢查；刪掉來源後留下壞連結；使用者在 `~/.claude/skills/x` 編輯時其實改到來源；各 agent 對 symlink 的支援不一致。
2. **複製，靠位元組比對判斷是否覆寫**：即現況，無法分辨使用者手改。
3. **複製＋擁有權標記＋同步帳本**：每個 Wells 寫出的資料夾放一個標記檔，`<state_dir>` 另存每個檔案寫入時的雜湊。只有「Wells 建立、且之後沒被改過」的資料夾可以更新或刪除。

### B. Workflow 格式
1. **新的 workflow DSL（步驟、條件、迴圈）**：表達力高，但是平行格式，且等於在 Wells 裡做編排引擎，而實際的判斷本來就由 lead agent 做。
2. **只用 Team Recipe**：能啟動 agent，但沒有地方放 lead 的操作說明與輸入參數。
3. **Skill 資料夾＋既有 Team Recipe＋既有 F36 範本，用一個小的 `workflow.json` 串起來**：說明是 SKILL.md，起隊是 `team.json`（`TeamRecipe`），各角色的首訊息是範本。

### C. CLI 命名
1. **新增 `wells skills ls|add|sync|remove`（複數）與既有 `wells skill`（單數）並存**：一字之差，`wells skill install` 與 `wells skills sync` 的差別難以記憶，doc_lint 與補完也容易混淆。
2. **全部收進單數的 `wells skill`**：內建的 `wells` 只是目錄中的一筆，`install` 保留為相容別名。與 `wells team`、`wells template`、`wells machine` 等單數命名一致。

## Decision
A 採用選項 3；B 採用選項 3；C 採用選項 2。

### 1. Skill 格式與名稱
- 一個 skill 是一個資料夾，名稱即資料夾名：`^[a-z0-9][a-z0-9-]{0,63}$`（與 Agent Skills 慣例相同）。必須有 `SKILL.md`，frontmatter 只用標準鍵 `name`（須等於資料夾名）與 `description`（必填，1–1024 字元）；其他鍵保留給 agent 自己解讀，Wells 不新增自訂 frontmatter 鍵。
- 其他檔案自由放置（`references/*.md`、`scripts/`、`templates/`）。限制：單檔 ≤ 1 MiB、整個資料夾 ≤ 5 MiB、≤ 200 個檔案、深度 ≤ 4；不跟隨 symlink（遇到即拒絕並說明）；執行檔會在審查畫面標示數量。
- 保留名稱：`wells` 與 `wells-` 前綴保留給內建；自訂 skill 與自訂 workflow（personal 與 project）都不可使用（`add` 時拒絕並建議改名；掃描到時標示為 invalid 且不同步、不可執行），因此專案 workflow 無法覆寫內建 workflow。內建 workflow 因此一律命名為 `wells-*`，安裝到使用者的 skills 目錄時不會撞到使用者自己的名稱。

### 2. 位置與優先順序
| 層 | 來源 | 可被覆寫 |
| --- | --- | --- |
| Built-in | 內嵌於 binary（`wells-core::skills::builtin`，見第 7 點） | `wells` 不可；`wells-*` workflow 也不可（名稱保留） |
| Personal | `$WELLS_SKILLS_DIR` 或 `~/.config/wells/skills/<name>/` | — |
| Project | `<repo>/.wells/skills/<name>/`（`<repo>` 為 `git rev-parse --show-toplevel`，非 git 則為 cwd） | — |

- 同名時 **project > personal**（與 F36 範本相同）。由於保留名稱，built-in 實際上不會與自訂同名，「project > personal > built-in」的順序只用在 Wells 自己解析名稱時（`wells skill show`、`wells workflow run`）。
- 同名的 personal 與 project skill 會分別同步到全域與專案目錄（第 3 點），agent 端誰優先由各 agent 決定；`wells skill ls` 以 `shadows personal` 標示，不嘗試改變 agent 的行為。
- 啟用狀態：`~/.config/wells/skills.json`：`{"schema":1,"targets":["agents","claude","codex","agy"],"disabled":["old-helper"]}`。預設四個目標皆開、所有 skill 皆啟用（未受信任的專案 skill 除外）。

### 3. 同步模型（複製＋標記＋帳本）
- **目標目錄**：
  - Built-in 與 personal → 全域：`~/.agents/skills`、`~/.claude/skills`、`~/.codex/skills`、`~/.gemini/antigravity/skills`（沿用 `SkillTarget`）。
  - Project → 只寫專案層：`<repo>/.claude/skills`、`<repo>/.agents/skills`（`<repo>/.codex/skills` 經驗證不被 Codex 讀取，已移除，見文末），絕不寫到全域目錄；寫入時把這些路徑加入 `<repo>/.git/info/exclude`（與 F58 處理 `/.worktrees/` 相同），不弄髒 `git status`。Antigravity 只有全域目錄，專案 skill 不寫給它。各 agent 實際讀取的路徑已於 F68 驗證（見文末）。
- **標記**：Wells 寫出的每個資料夾含 `.wells-managed.json`：`{"managed_by":"wells","name":"pr-checklist","scope":"personal","source":"/Users/…/.config/wells/skills/pr-checklist","version":"0.3.0","tree_sha256":"…"}`。
- **帳本**：`<state_dir>/skills/ledger.json`，每筆 `{target_root, name, scope, version, files: {relpath: sha256}, written_at_ms}`，原子寫入。
- **每個（skill，目標）的狀態**（純函式 `plan_sync(sources, targets_snapshot, ledger) -> SyncPlan`）：
  | 狀態 | 條件 | 動作 |
  | --- | --- | --- |
  | `create` | 目標資料夾不存在 | 寫入 |
  | `unchanged` | 有標記、檔案雜湊＝帳本＝來源 | 無 |
  | `update` | 有標記、檔案雜湊＝帳本、來源不同 | 覆寫；刪除帳本中有而來源已沒有的檔案；使用者另外加入的檔案保留 |
  | `modified` | 有標記、但檔案雜湊≠帳本（使用者改過） | 跳過並回報；`--force` 先備份到 `<state_dir>/skills/backups/<ts>/<target>/<name>/` 再覆寫 |
  | `unmanaged` | 資料夾存在但沒有標記，且不是可接管的舊版 `wells`（見下） | **永不碰觸**，`--force` 也不行；提示改名 |
  | `remove` | 帳本有、來源已刪除或停用、且未被修改 | 刪除帳本列出的檔案與標記，資料夾空了才移除 |
  | `keep` | 應移除但已被修改 | 保留並回報 |
  | `blocked` | 專案 skill 未受信任 | 不寫入，附上信任指令 |
- **舊版 `wells` 接管**：舊版 `wells skill install` 沒寫標記。binary 內建所有已發行版本 SKILL.md 的 SHA-256（`LEGACY_WELLS_SKILL_SHA256`）；`wells/SKILL.md` 雜湊命中且資料夾只有這一個檔案時視為 Wells 管理（狀態 `update`）；否則為 `modified`。
- **寫入**：逐檔寫 `.tmp` 後 rename；先寫內容、最後寫標記與帳本，中途失敗時下次 `plan_sync` 會看到 `modified` 而不會誤刪。只在目標根目錄之內操作，拒絕任何解析後跑出根目錄的路徑。
- **觸發**：明確操作：`wells skill sync`、`wells skill add`（只同步剛加入的 personal skill）、Settings › Skills 的 Sync now、F70 升級提示的 Update。
- **自動同步（選擇加入，預設關閉）**：`skills.json` 的 `"auto_sync_personal": false`；以 Settings › Skills 的「Auto-sync personal skills」開關或 `wells skill sync --auto on|off` 切換。開啟後，只在 Wells.app 執行期間監看 personal 來源目錄（FSEvents，變更後去抖 2 秒），以 `--only <變更的 skill>` 執行與手動同步完全相同的 `plan_sync`／`apply_sync`：標記與帳本規則不變，`modified`、`unmanaged`、`keep` 一律跳過（自動同步永遠不帶 `--force`、不備份覆寫），跳過的項目在 Settings › Skills 與通知收件匣（F49）各記一筆，同一項目在內容再次改變前不重複通知。Built-in 不在監看範圍（由 F70 升級提示處理）；**專案 skill 永不自動同步**，即使已受信任。CLI 沒有常駐監看；App 未執行時只能手動同步。
- **Dry-run**：`wells skill sync --dry-run` 與 App 的 Sync preview 都只呼叫 `plan_sync`，不寫任何檔案。

### 4. 安全模型
- **專案 skill 預設不受信任**。信任以內容雜湊為準（沿用 ADR-0035 擴充面板的做法）：`<state_dir>/skills/trust.json` 記錄 `{repo_root, name, tree_sha256, trusted_at_ms}`。內容改變（例如切換分支或 pull）後回到未受信任，並標示「changed since you trusted it」。
- 信任方式：CLI `wells skill trust <name> --sha <前 8 碼以上>`，雜湊必須取自 `wells skill show <name>` 的輸出，確保看過內容；App 的「Review & trust…」顯示完整檔案清單、SKILL.md 全文、執行檔數量，按 Confirm 才記錄。
- 未受信任的專案 skill 不同步；未受信任的專案 workflow 不能執行（`wells workflow run` 回錯誤並附信任指令）。Personal skill 由使用者自己放入，不需信任步驟。
- Skill 只是指示，Wells 無法阻止 agent 自行執行 `git push` 或 `gh pr create`；限制 agent 權限屬於各 agent 自己的設定。內建 workflow 的指示一律要求 agent 停在「交給使用者確認」的步驟（第 6 點）。
- 測試：所有測試把 `HOME`、`WELLS_SKILLS_DIR`、`WELLS_STATE_DIR`、`WELLS_CONFIG_DIR` 指向沙盒；agent 一律用 PATH 中的假 CLI（與 F59 相同），PATH 只含假 CLI 目錄與 `/usr/bin:/bin`，絕不執行真實 `claude`、`codex`、`gemini`、`gh`、`glab`。

### 5. Workflow 格式
Workflow 就是一個多了 `workflow.json` 的 skill 資料夾：

```
wells-write-review/
├── SKILL.md            # 給 lead 的操作說明（同時也是可同步的一般 skill）
├── workflow.json       # 輸入、起隊方式
├── team.json           # 既有 TeamRecipe 格式
└── templates/
    ├── implementer.md  # 既有 F36 範本格式
    └── reviewer.md
```

`workflow.json`：

```json
{
  "schema": 1,
  "title": "Write + review",
  "recipe": "team.json",
  "worktree": "team",
  "requires": ["git"],
  "inputs": [
    {"name": "task", "required": true, "description": "What to implement"},
    {"name": "implementer", "default": "claude", "choices": ["claude", "codex", "gemini"]},
    {"name": "reviewer", "default": "codex", "choices": ["codex", "claude", "gemini"]},
    {"name": "max_rounds", "default": "3", "pattern": "^[1-9]$"}
  ]
}
```

`team.json`（`TeamRecipe`，新增兩個可選欄位）：

```json
{
  "name": "write-review-{{slug}}",
  "lead": {"agent": "{{implementer}}", "name": "implementer", "template": "implementer", "task": "{{task}}"},
  "workers": [
    {"agent": "{{reviewer}}", "name": "reviewer", "template": "reviewer",
     "task": "Review the implementer's changes for: {{task}}. Stop after {{max_rounds}} rounds."}
  ]
}
```

- **`TeamRecipeMember` 新增 `template: Option<String>`**：解析順序為 workflow 資料夾的 `templates/`，再來 project、personal 範本（F36）。範本提供 command、args、labels、首訊息模式與本文。
- **首訊息**：worker 的首訊息＝範本本文＋`task`，走 F36 的首訊息機制（預設 `arg`）。Lead 的首訊息＝SKILL.md 本文（去掉 frontmatter）＋`## Inputs`＋`## Team`（team 名稱、成員位址、worktree 路徑）＋workflow 資料夾的絕對路徑（讓 lead 讀 `references/`）。Lead 不依賴 skill 已同步，任何 agent（包括沒有 skills 目錄的）都能跑。
- **輸入代入**：先把 `team.json` 解析成 `serde_json::Value`，只在字串值中代入 `{{name}}`（值本身不再展開，也不經 shell），再反序列化為 `TeamRecipe` 並 `validate()`。`{{slug}}` 由 `task` 產生（小寫英數、最多 24 字）。未知變數與不符 `choices`／`pattern` 的值在啟動任何 session 前失敗。
- **`worktree`**：`none`（成員在 cwd）、`team`（建立一個 `<repo>/.worktrees/wells-<team>`，沒有自己 `cwd`／`worktree` 的成員都用它）、`member`（沿用 recipe 的 `worktree: true`，ADR-0011）。
- 既有 `wells team up <recipe>` 也接受新增的 `template` 欄位，兩者共用 `spawn_recipe_member`。

### 6. 內建 Workflow
| 名稱 | 起隊（team.json） | Lead 的做法（SKILL.md 摘要） |
| --- | --- | --- |
| `wells-parallel` | 只有 lead；輸入 `task`、`workers`（預設 3，上限 6）、`worker_agent` | 拆成互不重疊的子任務；每個以 `wells team spawn <team> --agent <worker_agent> --worktree --task …` 啟動；`wells supervise --parent "$WELLS_SESSION_ID"` 等待；逐一審查 `git diff`，在本機以 `git merge --no-ff` 合併到 `wells/<team>/integration` 分支（從 lead 起始分支建立，在自己的 worktree 中）；最後回報整合分支與各 worker 的摘要，由使用者決定是否合併到起始分支，lead 不動起始分支；`wells team broadcast` 通知；清理 worker 的 worktree。不 push。 |
| `wells-write-review` | lead＝implementer、worker＝reviewer（可為不同供應商，如 Codex）；`worktree: team` | Implementer 完成一輪後 `wells team msg <team> reviewer …`；reviewer 只讀 `git diff`、不修改檔案，回覆 `APPROVED` 或編號的問題清單；最多 `max_rounds` 輪，未通過時交給使用者（`wells report --state needs_you`）。 |
| `wells-bug-hunt` | 只有 lead；輸入 `symptom`、`hypotheses`（預設 3）、`agents` | Lead 先寫出 N 個可證偽的假設，每個以 `wells team spawn <team> --agent <kind> --worktree --task …` 交給一個 investigator，要求回報固定格式（假設、證據、重現步驟、信心）；investigator 不修正程式；lead 比對證據，宣告根因並詢問使用者是否接著修。 |
| `wells-issue-to-pr` | 只有 lead；輸入 `issue`（Jira key）；`worktree: team`，但 worktree 名稱沿用 F58 的 `<KEY>-<slug>`、team 名稱為 key | 讀工單（`wells jira` 讀取路徑）→ 在 worktree 實作 → 跑測試 → 本機 commit → 執行 `wells desktop run git.create_pr`，它只會打開 App 內的確認面板（ADR-0039）；App 未執行時請使用者打開 Git 視圖按 Create PR…。Skill 明確禁止 agent 自行 `git push`、`gh pr create`、轉換 Jira 狀態或留言（F58 寫入只能在 App 確認）。 |

- F58 的工單讀取與 worktree 建立邏輯從 `wells-app::issues` 移到 `wells-core`（`jira` 已在 core；新增 `wells-core::issues::worktree`），CLI 與 App 共用。
- App：⌘⇧J 工單浮層的 Start ▶ 旁新增「Start with workflow…」，預填 `issue`。

### 7. Crate 邊界
- 新模組 `wells-core::skills`：`catalog`（掃描三層、名稱解析、frontmatter 驗證）、`sync`（`plan_sync`、`apply_sync`、帳本、標記、備份）、`trust`、`workflow`（讀 `workflow.json`、輸入驗證與代入、產生起隊計畫）、`builtin`（內嵌的 Wells Skill 與內建 workflow 的檔案清單 `&[(&str, &[u8])]`，`include_bytes!`）。App 與 CLI 都只呼叫 core。
- `crates/wells-cli/assets/SKILL.md` 移到 `crates/wells-core/assets/skills/wells/`；內建 workflow 在 `crates/wells-core/assets/skills/wells-*/`。`EMBEDDED_SKILL_MD` 保留為主檔的別名，`wells skill print` 仍印主檔。

### 8. CLI
```
wells skill ls [--scope builtin|personal|project] [--workflows] [--cwd <dir>] [--json]
wells skill show <name> [--cwd <dir>] [--json]            # 檔案清單、tree sha256、各目標狀態
wells skill add <folder> [--project] [--name <name>] [--no-sync]
wells skill remove <name> [--project] [--yes]             # 刪來源（需 --yes），並移除 Wells 管理的副本
wells skill enable|disable <name>
wells skill trust|untrust <name> --sha <prefix>
wells skill sync [--target agents|claude|codex|agy|all] [--only <name>…] [--dry-run] [--force] [--json]
wells skill sync --auto on|off                            # 只切換 auto_sync_personal，不執行同步
wells skill status [--target …] [--dir <path>] [--json]   # 既有；擴充為所有受管 skill
wells skill print [--file <relpath>]                      # 既有；可印參考檔
wells skill install [--target …] [--dir <path>] [--dry-run] [--json]   # 相容：= sync --only wells

wells workflow ls [--cwd <dir>] [--json]
wells workflow show <name> [--input k=v…] [--json]        # 印出解析後的起隊計畫，不啟動
wells workflow run <name> [--input k=v…] [--task <text>] [--cwd <dir>] [--dry-run] [--json]
```
`--task <text>` 是 `--input task=<text>` 的簡寫。`wells skill install --dir <path>` 的行為保持不變（寫出整個 `wells` 資料夾），以免破壞既有腳本。結束碼：0 成功；1 有 `modified`／`unmanaged`／`keep`／`blocked` 項目（已完成其他項目）；2 參數錯誤。

### 9. App
- **Settings › Skills**（第四個分頁，位於 Shortcuts 之後；詳細元素見 F68）：目標目錄開關、Auto-sync personal skills 開關、清單（名稱、類型、範圍、各目標狀態、啟用開關）、詳情（來源、檔案、信任）、Sync preview → Sync now（第二次點擊才寫入）、Add skill folder…、Remove。
- **啟動器**：新增 Workflow 區段，依 `inputs` 產生欄位，顯示起隊預覽後按 Start（F69）。
- **升級提示**：沿用 `render_top_warning` 的頂部橫幅（F70）。
- **桌面動作**：`skills.open`、`skills.sync_preview`（只計算計畫）、`skills.sync`（只打開確認）、`workflow.open`（打開啟動器並預填，不直接啟動）。

### 10. Wells Skill 拆分（F70）
- 主檔 `SKILL.md` ≤ 150 行：用途、核心規則（Agent Operating Rules）、最常用的 10 個指令、參考檔索引（何時該讀哪一份）。
- `references/`：`teams.md`、`waiting-and-io.md`、`sub-agents.md`、`layout-and-desktop.md`、`notifications-and-cleanup.md`、`history-and-revive.md`、`api.md`、`workflows.md`（列出內建 workflow 與 `wells workflow run`）。
- **版本**：標記檔記錄 `version`（Wells 版本）與 `tree_sha256`。`skill status` 狀態為 `up_to_date`、`outdated`（受管、未修改、版本較舊或內容不同）、`modified`、`missing`、`unmanaged`，取代現在只看位元組的判斷。
- **升級提示**：App 啟動時（以及 F50 更新後重啟）在背景計算內建 `wells` 於已啟用目標的狀態。有 `outdated` 時顯示橫幅，按鈕 Update 執行 `sync --only wells`（不含 `modified`）；Later 把 `skills_notice_dismissed_version` 記入偏好，下一版才再提示。全部 `missing`（從未安裝）不提示，只在 Settings › Skills 顯示 Install。CLI：`wells update` 完成後若偵測到 `outdated`，多印一行 `run \`wells skill sync --only wells\``。

### 11. 不在範圍內
公開的 skill 市集或下載／分享；同步到遠端機器（F43–F46）；Gemini CLI、Cursor、OpenCode 的 skills 目錄；在 App 內編輯 skill（以 F56 的 IDE 跳轉開啟）；專案 skill 與 built-in 的自動同步、App 未執行時的自動同步；強制限制 agent 的權限；skill 之間的依賴與版本約束；Claude Code plugin／marketplace 格式；workflow 的條件與迴圈 DSL；Windows／Linux。

## Consequences
- **Positive**：使用者手寫的 skill 不會被覆寫或刪除；升級後能明確分辨「舊版」與「被改過」；專案 skill 必須看過才會生效；workflow 完全沿用 recipe 與範本，`wells team up` 同時受益；Wells Skill 的主檔變短，agent 需要時才讀參考檔。
- **Trade-offs / Risks**：
  - 複製代表來源修改後要重新同步；預設以 `out of sync` 標示，使用者可開啟 personal 的自動同步（僅 App 執行時）。專案 skill 仍須手動同步。
  - 標記檔是一個多出來的點檔；若某個 agent 把它當成 skill 內容的一部分，影響僅是多讀一個小 JSON。
  - 帳本遺失時，所有受管資料夾會被判為 `modified`（安全方向的失敗），`--force` 會先備份。
  - 內建 workflow 依賴 lead agent 照指示行事；Wells 只保證 PR 與 Jira 寫入的入口需要確認，無法阻止 agent 繞過。
  - 專案層的 `.claude/skills` 等目錄由 Wells 寫入工作樹；以 `.git/info/exclude` 避免提交，但若倉庫本身已追蹤這些目錄，`unmanaged` 規則會讓 Wells 不碰它們。
  - `LEGACY_WELLS_SKILL_SHA256` 需要在每次發行時更新；由 F70 的單元測試確保目前內嵌內容的雜湊在清單中。
- **Verification**（依 AGENTS.md 第 3 節）：
  - **Unit（`wells-core::skills`，純記憶體或暫存目錄）**：名稱與 frontmatter 驗證（保留名稱、長度、`name` 不等於資料夾名、缺 description）；大小／檔數／深度／symlink 拒絕；三層掃描與 project > personal；`plan_sync` 的每個狀態（create、unchanged、update 刪除過期檔但保留使用者加入的檔、modified、unmanaged 即使 `--force`、remove、keep、blocked）與舊版 `wells` 接管；寫入中斷後重算；路徑逃逸；信任雜湊與內容改變後失效；自動同步的觸發判斷（只有 personal、關閉時不動作、去抖、跳過 modified／unmanaged 且不帶 force、重複通知抑制）；`workflow.json` 解析、輸入必填／choices／pattern、代入只在字串值且不遞迴、`{{slug}}`、未知變數；`TeamRecipeMember.template` 解析順序；首訊息組裝（lead 含 SKILL.md 本文、Inputs、Team；worker 含範本與 task）；升級橫幅判斷（outdated／modified／missing／已 Later）；`LEGACY_WELLS_SKILL_SHA256` 含目前內嵌雜湊；doc_lint 涵蓋所有內建檔案，主檔連到每個參考檔且連結都存在。
  - **TestSandbox 整合**：`wells skill sync` 在沙盒 `HOME` 中建立、更新、跳過手改、`--force` 備份、不碰手寫 skill、移除停用者；專案 skill 未受信任時被擋、信任後只寫入專案層並更新 `.git/info/exclude`；`wells workflow run wells-write-review` 以假 `claude`／`codex` 起隊（team 成員、共享 worktree、首訊息內容）；`wells-parallel` 的 lead 首訊息與 worktree；`wells-parallel` 的整合分支名稱；未受信任的專案 workflow 被拒；名為 `wells-*` 的專案 workflow 被標示 invalid；舊版 `wells/SKILL.md` 升級後為 `up_to_date` 且無殘留。每個 feature 3–8 條路徑。
  - **GPUI headless**：Settings › Skills 的清單、狀態、Sync preview 不寫檔、Sync now 才寫；Review & trust 需 Confirm；啟動器 workflow 欄位與 Start；升級橫幅 Update／Later；`skills.sync` 與 `workflow.open` 動作只打開確認或啟動器。

## 已驗證（F68，2026-12-22，依各工具公開文件，未執行真實 CLI）
| 工具 | 全域（使用者）目錄 | 專案目錄 | 來源 |
| --- | --- | --- | --- |
| Claude Code | `~/.claude/skills/<name>/SKILL.md` | `<repo>/.claude/skills/<name>/SKILL.md` | https://code.claude.com/docs/en/skills |
| Codex | `~/.agents/skills`（另有 `/etc/codex/skills` 與內建）；舊版的 `~/.codex/skills` 已不在官方文件中 | 從 cwd 到 repo 根的每一層 `.agents/skills` | https://developers.openai.com/codex/skills 、https://developers.openai.com/codex/concepts/customization |
| Antigravity | 新版 `~/.gemini/config/skills`；舊路徑 `~/.gemini/antigravity/skills` 仍受支援 | `<workspace>/.agents/skills`（舊 `.agent/skills` 仍相容） | https://antigravity.google/docs/skills |
| 共用 `.agents` 慣例 | `~/.agents/skills`（Codex 讀取） | `<repo>/.agents/skills`（Codex、Antigravity 讀取） | 同上 |

結論與實作：
- **專案層目標只保留 `<repo>/.claude/skills` 與 `<repo>/.agents/skills`**。`<repo>/.codex/skills` 不被 Codex 讀取，已從預設目標移除；Codex 與 Antigravity 透過 `<repo>/.agents/skills` 取得專案 skill。格式與同步規則不變。
- 全域目標維持四個（`agents`、`claude`、`codex`、`agy`），路徑與 ADR-0011 相同，以免破壞既有安裝；`~/.codex/skills` 與 `~/.gemini/antigravity/skills` 屬舊路徑但無害。是否改寫到 `~/.gemini/config/skills` 留給後續 feature 決定。

## 實作備註（F68）
- **自動同步的變更偵測**：不新增 FSEvents 相依套件，改為 App 執行期間每秒讀取 personal 來源資料夾的中繼資料指紋（相對路徑、大小、mtime、mode），與擴充目錄的做法相同；去抖 2 秒、只處理變更的 skill 等規則不變。成本為每秒一次小型目錄走訪，只在開啟自動同步時進行。
- **建立時的寫入順序**：新建資料夾時先寫一份標記，再寫內容、最後重寫標記與帳本。中途失敗時資料夾有標記但帳本沒有紀錄，下次 `plan_sync` 判為 `modified`（而非 `unmanaged`），`--force` 會先備份再覆寫。
- **不移除的情況**：來源變成 invalid（例如 frontmatter 打錯）或專案 skill 內容改變而失去信任時，既有副本保留，不視為「來源已刪除」。關閉某個目標只停止同步，不刪除該目標中的副本。
- **`install --dir`** 保持原本只比對位元組、整個覆寫 `wells` 資料夾的行為；不帶 `--dir` 時為 `sync --only wells`，被手改的副本回報 `skipped`，沒有標記的資料夾回報 `conflict`，兩者皆以結束碼 1 結束。

## 實作備註（F69）
- **內建 workflow 資料夾**：內建 workflow 只存在於 binary，給 lead 的「workflow 資料夾路徑」是啟動時寫出的 `<state_dir>/skills/workflows/<name>/`（內容相同才略過），讓 lead 能讀 `templates/` 與 `references/`。Personal／project workflow 直接用來源資料夾。
- **Lead 首訊息的佔位字**：SKILL.md 本文中的 `<team>` 與 `<輸入名稱>`（如 `<worker_agent>`）在 lead 首訊息中換成實際值；檔案本身維持可被 doc_lint 解析的佔位寫法。
- **`{{slug}}`**：取自 `task`，沒有 `task` 時取第一個必填輸入（例如 `wells-bug-hunt` 的 `symptom`）。`worktree: team` 的資料夾為 `<repo>/.worktrees/wells-<team>`、分支 `wells/<team>/team`（`<team>` 經 `slugify_team_component` 縮短）；需要 Jira 的 workflow 改用 F58 的 `<KEY>-<slug>` 作為資料夾與分支。
- **F58 共用**：`wells-core::issues` 提供 `ensure_issue_worktree`／`ensure_named_worktree`（透過 `GitRun` trait，App 以 `ReviewOptions` 實作，CLI 用 `SystemGit`）與 `plan_issue_start`；`plan_open_issue` 仍在 App。
- **App 啟動**：lead 以 `LaunchIntoPane` 開新分頁（`FolderLaunch.extras` 帶 labels、task、worktree 與 worker 清單）；lead 啟動並送出 `PaneSpawned` 後，backend 以同一個 team、`parent_session_id`＝lead 啟動 worker（不開分頁，出現在 Team 側欄）。App 一律以參數傳遞首訊息（範本若設 `stdin` 也改為參數）；CLI 支援 `stdin` 模式。啟動器預覽不連 Jira，worktree 名稱在按 Start 讀到工單後才確定。
- **`workflow.open`**：參數 `name` 與萬用字元參數 `input.*`（`desktop_actions::validate_params` 支援以 `.*` 結尾的參數名稱）。
- **同步**：內建 workflow 同時是一般 skill，`wells skill sync` 會把它們與 `wells` 一起寫到各 agent 的 skills 目錄。

## 實作備註（F70）
- 參考檔定為 5 份（`teams-and-sub-agents.md`、`workflows.md`、`layout-and-desktop.md`、`recovery-and-cleanup.md`、`api.md`），取代第 10 節原列的 8 份；檔案越多 agent 越難判斷該讀哪份。
- 拆分後新安裝都帶標記檔，`LEGACY_WELLS_SKILL_SHA256` 只收錄已發行的單檔版本並以 `scripts/check-legacy-skill-hashes.sh` 於發行前檢查；不再要求「目前內嵌雜湊在清單中」。
- `skills_notice_dismissed_version` 存於 `skills.json`。
- 判斷函式：`skill_notice(statuses, dismissed_version, current_version)`；狀態來自 `wells_states_in_plan`，與 `wells skill status` 使用同一份計畫。
