# F68 — 自訂 Skill 管理與同步

- **Status**: `pending`
- **Dependencies**: F17, F42, F61；Settings › Skills 介面等 v2 設計系統（[brief-v2](../docs/design/brief-v2.md)）定案後依其實作
- **ADR**: [ADR-0047](../docs/adr/ADR-0047-skills-workflows-and-sync.md)
- **開工時機**：原本排在 ⌘P 工具彈出視窗／釘選之後；該工作已由 F73 完成，依依賴可開工

## 目標

使用者的個人與專案 skill 由 Wells 集中管理，同步到各家 agent 的 skills 目錄，而且絕不覆寫或刪除使用者在那些目錄裡手寫的 skill。內建的 `wells` skill 改由同一套同步機制寫出。F69（workflow）與 F70（Wells Skill 拆分與升級提示）都建立在這裡的目錄、帳本與 Settings 頁面上。

## 範圍

### 來源與目標
```
~/.config/wells/skills/              # personal（$WELLS_SKILLS_DIR 可覆寫）
├── pr-checklist/
│   ├── SKILL.md
│   └── references/style.md
└── release-notes/
    └── SKILL.md
<repo>/.wells/skills/                # project，需信任後才同步
└── deploy-runbook/
    ├── SKILL.md
    └── scripts/check.sh
~/.config/wells/skills.json          # 目標開關、停用清單、auto_sync_personal（預設 false）
<state_dir>/skills/ledger.json       # 每個寫出檔案的 sha256
<state_dir>/skills/trust.json        # 專案 skill 的信任（repo、name、tree_sha256）
<state_dir>/skills/backups/<ts>/…    # --force 覆寫前的備份
```

同步後（personal 與 built-in 寫到全域，project 只寫專案層）：
```
~/.claude/skills/
├── wells/              .wells-managed.json  ← Wells 管理
├── pr-checklist/       .wells-managed.json  ← Wells 管理
└── my-handwritten/                          ← 使用者手寫，永不碰觸
<repo>/.claude/skills/deploy-runbook/  .wells-managed.json
<repo>/.git/info/exclude              新增 /.claude/skills/deploy-runbook/ 等
```

### 核心（`wells-core::skills`）
- `catalog`：掃描 built-in、personal、project；名稱規則 `^[a-z0-9][a-z0-9-]{0,63}$`，`wells`／`wells-*` 保留；frontmatter `name`＝資料夾名、`description` 必填；大小、檔數、深度限制；拒絕 symlink。
- `sync`：`plan_sync` 純函式產生 `create|unchanged|update|modified|unmanaged|remove|keep|blocked`；`apply_sync` 逐檔原子寫入、最後寫標記與帳本；`--force` 只作用於 `modified`，先備份；舊版 `wells/SKILL.md` 以 `LEGACY_WELLS_SKILL_SHA256` 接管。
- `trust`：tree sha256（排序後的相對路徑＋內容）；內容改變即失效。
- 名稱保留：`wells`、`wells-*` 不可用於任何 personal／project skill 或 workflow；掃描到時標示 invalid，不同步、不可執行，因此專案 workflow 無法覆寫內建。
- `auto_sync`：選擇加入、預設關閉。只在 Wells.app 執行期間以 FSEvents 監看 personal 來源目錄，變更後去抖 2 秒，對變更的 skill 執行與手動相同的 `plan_sync`／`apply_sync`；永不帶 `--force`，`modified`／`unmanaged`／`keep` 一律跳過，並在 Settings › Skills 與通知收件匣（F49）各記一筆（同一內容只通知一次）。Built-in 與專案 skill 永不自動同步。
- 把 `crates/wells-cli/assets/SKILL.md` 移到 `crates/wells-core/assets/skills/wells/SKILL.md`，`EMBEDDED_SKILL_MD` 保留為別名（本 feature 不拆分內容，拆分在 F70）。

### CLI（全部在單數的 `wells skill` 之下，理由見 ADR-0047 選項 C）
```
$ wells skill ls
NAME            KIND      SCOPE     ENABLED    AGENTS   CLAUDE    CODEX     AGY
wells           skill     built-in  yes        synced   synced    outdated  off
pr-checklist    skill     personal  yes        synced   edited    synced    off
release-notes   skill     personal  no         -        -         -         off
deploy-runbook  skill     project   untrusted  -        -         -         -
  (project: /Users/me/src/api; shadows personal: no)

$ wells skill sync --dry-run
plan (dry run, nothing written)
  update    wells           ~/.codex/skills/wells           0.2.0 -> 0.3.0
  skip      pr-checklist    ~/.claude/skills/pr-checklist   edited since last sync; --force backs it up and replaces it
  conflict  review          ~/.claude/skills/review         exists and was not created by Wells; left untouched
  blocked   deploy-runbook  /Users/me/src/api               not trusted: wells skill show deploy-runbook, then wells skill trust deploy-runbook --sha 3f9a1c2e
  remove    release-notes   ~/.agents/skills/release-notes  disabled
summary: 1 update, 1 remove, 1 skip, 1 conflict, 1 blocked

$ wells skill show deploy-runbook
deploy-runbook (project, /Users/me/src/api/.wells/skills/deploy-runbook)
description: Steps to deploy the API to staging and verify health checks.
tree sha256: 3f9a1c2e8b0d…
files: SKILL.md (2.1 KiB), scripts/check.sh (0.4 KiB, executable)
trust: not trusted
--- SKILL.md ---
…full content…
```
其他指令：`add <folder> [--project] [--name] [--no-sync]`（複製進來源目錄並驗證；預設只同步這一個）、`remove <name> [--project] --yes`、`enable|disable`、`trust|untrust --sha`、`sync --auto on|off`（只切換自動同步設定並印出目前狀態，不執行同步；CLI 本身不常駐監看）、`status`（擴充為所有受管 skill）、`install`（相容別名，= `sync --only wells`；`--dir` 行為不變）。結束碼：有 skip／conflict／keep／blocked 時為 1。

### App：Settings › Skills
在 Workspace、Appearance、Shortcuts 之後新增 **Skills** 分頁（`settings-tab-skills`）。
- **Auto-sync personal skills** 開關（`skills-auto-sync`，預設關閉）：說明文字「While Wells is open, sync personal skills after you change them. Edited copies and folders Wells didn't create are never touched. Project skills always need Sync now.」；開啟時顯示最後一次自動同步時間與跳過項目數（`skills-auto-sync-status`）。
- **Agent directories** 列：四個開關 Shared（`~/.agents/skills`）、Claude Code、Codex、Antigravity，各自顯示路徑與「folder not found」提示（`skills-target-agents|claude|codex|agy`）。
- **篩選**：All／Built-in／Personal／Project／Workflows（`skills-filter-*`）；專案範圍取目前 Space 的資料夾。
- **清單列**（`skills-row-<i>`）：名稱、類型徽章（Skill／Workflow）、範圍徽章（Built-in／Personal／Project）、每個目標一個狀態標記（synced、outdated、edited、conflict、off、out of sync）、啟用開關（`skills-enable-<i>`；未受信任時停用並顯示「Untrusted」）。
- **詳情窗格**：description、來源路徑與 Reveal in Finder（`skills-reveal`）、檔案清單（標示執行檔）、tree sha256、各目標的完整路徑與狀態說明。專案 skill 顯示信任狀態與「Review & trust…」（`skills-trust`），打開唯讀的 SKILL.md 全文與檔案清單，按 Confirm（`skills-trust-confirm`）才記錄；已信任者有 Untrust。Remove（`skills-remove`）需第二次確認（`skills-remove-confirm`）。
- **底部**：Add skill folder…（`skills-add`，資料夾選擇器，加入 personal）、Open skills folder（`skills-open-folder`）、Sync preview（`skills-sync-preview`，顯示與 CLI 相同的計畫）、Sync now（`skills-sync-confirm`，只在預覽顯示後可按）、`skills-notice` 結果列。
- 所有掃描與寫入在背景執行緒，以 generation 丟棄過時結果。
- 桌面動作：`skills.open`、`skills.sync_preview`（不寫入）、`skills.sync`（只打開確認）。

## 不在範圍內

公開市集與下載；遠端機器；Gemini CLI、Cursor、OpenCode 的目錄；App 內編輯 skill；專案 skill 與 built-in 的自動同步；App 未執行時的自動同步（CLI 常駐監看）；per-skill-per-target 的細部開關；`wells skill lint`（以真實 CLI 解析自訂 skill 內的 `wells` 指令）。

## Definition of Done

- [ ] ADR-0047 狀態改為 Accepted
- [ ] `wells-core::skills` 的 catalog、sync、trust 完成；內建 `wells` skill 改由 `apply_sync` 寫出，既有 `wells skill install|status|print` 行為與輸出相容
- [ ] `wells skill ls|show|add|remove|enable|disable|trust|untrust|sync` 完成，`--dry-run` 不寫任何檔案，`--json` 輸出穩定
- [ ] 手寫 skill（沒有標記）在任何情況下都不被修改或刪除，包括 `--force`
- [ ] 專案 skill 未受信任時不同步；內容改變後信任失效；只寫入專案層並更新 `.git/info/exclude`
- [ ] Settings › Skills 分頁與上述元素、桌面動作完成
- [ ] 自動同步：預設關閉；開啟後只在 App 執行時同步 personal skill，跳過 modified／unmanaged 並通知，專案 skill 永不自動同步
- [ ] `wells`／`wells-*` 名稱在 personal 與 project 都被拒絕
- [ ] `crates/wells-cli/assets` 的 doc_lint 改為讀取 core 的內建檔案，仍涵蓋 Wells Skill
- [ ] SKILL.md 的「Discovery & Setup」與 README 更新為新指令
- [ ] 單元、GPUI headless 與 TestSandbox 測試通過，`./scripts/verify.sh` 全綠

## 測試計畫

- **Unit（`wells-core::skills`）**：名稱與 frontmatter（保留名稱、`name` 不符、缺 description、超長）；大小／檔數／深度、symlink；三層掃描與 project > personal、`shadows personal`；`plan_sync` 每一個狀態，含 update 時刪除帳本中過期的檔、保留使用者另加的檔；`modified` 遇 `--force` 先備份、`unmanaged` 遇 `--force` 仍跳過；停用後 remove／keep；舊版 `wells` 雜湊命中與不命中；寫入中途失敗後重算為 `modified`；`../` 與絕對路徑逃逸；tree sha256 穩定性（檔案順序、權限位元）與信任失效；`skills.json` 缺漏與損毀、`auto_sync_personal` 預設 false；自動同步判斷（關閉時不動作、只處理 personal、去抖合併多次變更、不帶 force、跳過項目只通知一次）；`wells-*` 專案 workflow 標示 invalid；`.git/info/exclude` 去重附加。
- **CLI parse**：`wells skill …`、`wells skill install --dir` 相容、`--sha` 前綴長度。
- **GPUI headless**：Skills 分頁列出三層與狀態；Auto-sync 開關預設關閉，開啟後修改 personal skill 會同步到目標、手改過的副本位元組不變且出現一筆收件匣通知、修改專案 skill 不會同步；Sync preview 後檔案系統不變，Sync now 後才寫入；Review & trust 需 Confirm；Remove 二次確認；`desktop run skills.sync` 只打開確認。
- **TestSandbox（`crates/wells-cli/tests/skills_cli.rs`，HOME、`WELLS_SKILLS_DIR`、`WELLS_STATE_DIR`、`WELLS_CONFIG_DIR` 指向沙盒）**：
  1. `add` + `sync` 寫入四個目標，帳本與標記正確，第二次 `sync` 全為 unchanged。
  2. 事先放一個手寫 `~/.claude/skills/review/`，`sync --force` 後位元組不變。
  3. 手改受管副本 → `skip`；`--force` 後備份存在且內容更新。
  4. `disable` + `sync` 移除未修改的副本，修改過的保留。
  5. 專案 skill：未信任被擋；以 `show` 的雜湊 `trust` 後只寫入專案層、`.git/info/exclude` 更新、全域目錄沒有它；改一個位元組後再次被擋。
  6. `wells skill sync --auto on` 寫入 `skills.json` 且不寫任何 skill 目錄；`--auto off` 還原。
  7. 預放舊版 `wells/SKILL.md`（雜湊在清單中）→ `status` 為 outdated，`sync` 後 up_to_date。
- 不執行任何真實 agent CLI；不讀取使用者真實的家目錄。
