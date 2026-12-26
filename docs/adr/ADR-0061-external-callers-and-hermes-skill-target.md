# ADR-0061: 外部呼叫者（無 `WELLS_SESSION_ID`）的 CLI 契約與只寫入指名 Hermes profile 的 Skill 目標（F84，延伸 ADR-0047）

- **Status**: Accepted
- **Date**: 2026-12-27
- **Related Features**: `F84`（延伸 ADR-0047、ADR-0059；F85／F86 以此為基礎）

## Context

Hermes Agent（本機 `hermes` v1.1.1，NousResearch hermes-agent，git 安裝）是不在 Wells PTY 裡執行的 agent。使用者希望 Hermes 能把工作交給 Wells：開一個專屬 worker、派工、等待、讀回、驗證、收尾。目前的限制：

1. **Wells Skill 假設呼叫者在 Wells 裡**：內建 `wells` skill 的 description 以「環境有 `WELLS_SESSION_ID`」為觸發條件；`wells send` 在有 `WELLS_SESSION_ID` 時才套信封（ADR-0059），父工作通知依 `WELLS_PARENT_SESSION_ID`（ADR-0051）。外部呼叫者沒有這些變數，完成時沒有父工作可通知。
2. **沒有一次性的探索指令**：外部呼叫者要分別跑 `wells --version`、`wells server status`、`wells ls --json` 才知道 CLI 路徑、版本、daemon 與目標，各指令輸出格式不同。
3. **Skill 同步目標固定為四個**：`TargetId::{Agents, Claude, Codex, Agy}`（`wells-core::skills::mod`），全部是家目錄下固定路徑。Hermes 的 skill 目錄依 profile 而異，且同一台機器有多個 profile（本機：`developer`、`hermes-chitchat`、`market-bot` 與預設的 `~/.hermes`），不能自動猜。

已驗證的 Hermes skill 規則（讀取本機安裝的原始碼，見 F84「已驗證事實」）：

- Profile 根目錄：預設 profile 為 `~/.hermes`，具名 profile 為 `~/.hermes/profiles/<name>`；執行中由 `HERMES_HOME` 決定（`hermes_constants.get_hermes_home`、`profile_layout_root`）。
- 本機 skill 目錄 = `<HERMES_HOME>/skills`（`hermes_constants.get_skills_dir`），技能可放在第一層（`<skills>/<name>/SKILL.md`）或分類資料夾下（`<skills>/<category>/<name>/SKILL.md`）。
- 同一層（tier）內兩個不同內容的同名 skill 會被拒絕載入（`agent/skill_utils.py` 註解「Inside ONE tier two different skills sharing a name stay ambiguous — refused」）；層級優先序 project > local > `skills.create_dir` > `skills.external_dirs`。
- 背景 curator 只處理 `.usage.json` 中 `created_by: agent` 的 skill；沒有該標記的本機 skill 屬「unmanaged」，不會被自動封存或合併（`tools/skill_usage.list_unmanaged_skill_names`），除非使用者執行 `hermes curator adopt`。`hermes curator lock <skill>` 可禁止 agent 自行修改。
- 前置 frontmatter 驗證：以 `---` 開頭、YAML mapping、必有 `name` 與 `description`（上限 1024 字元）、body 非空（`optional-skills/software-development/hermes-agent-skill-authoring/SKILL.md` 引述 `tools/skill_manager_tool.py::_validate_frontmatter`）。

## Options Considered

1. **新增 `hermes` CLI 包裝層（Wells 呼叫 `hermes skills install`）**：讓 Hermes 自己安裝。缺點：`hermes skills install` 面向 registry／hub（`hermes skills --help`：「from the Hermes index, well-known agent skill endpoints, GitHub, and other registries」），hub 安裝的 skill 會被 `hermes skills check/update` 管理，和 Wells 的帳本衝突；而且測試必須執行真實 `hermes`，違反專案規則。
2. **把 Hermes 加進 `TargetId::ALL`，自動偵測 profile**：與其他四個目標一致。缺點：多 profile 時無法判斷該寫哪一個，會寫進使用者沒想要的 profile；違反「只寫入明確指名的 profile」。
3. **寫到 Wells 自有目錄，請使用者把它加入 `skills.external_dirs`**：curator 對 external dirs 唯讀，最安全。缺點：需要修改 Hermes `config.yaml`，F84 明確不得自動修改 Hermes 設定；手動步驟增加失敗點。保留為文件中的可選做法。
4. **新增需指名 profile 的 `hermes` 目標，沿用 F68 的 plan/apply、標記、帳本與衝突保護（採用）**。

## Decision

### Hermes skill 目標

- 新增 `TargetId::Hermes`，**不在** `TargetId::ALL`、不受 `skills.json` 的目標開關影響、不參與 `wells skill sync`（未指名時）、Settings › Skills 的「Install for all agents」與 F68 auto-sync。
- 只在明確帶 `--hermes-profile <name>` 時運作：
  ```
  wells skill sync --only wells --target hermes --hermes-profile developer --dry-run
  wells skill sync --only wells --target hermes --hermes-profile developer
  wells skill status --target hermes --hermes-profile developer [--json]
  wells skill uninstall --target hermes --hermes-profile developer   # 只移除未修改的受管副本
  ```
- Profile 解析（純函式 `resolve_hermes_profile(root, name)`）：`root` 預設 `~/.hermes`，可由 `--hermes-root <dir>` 或 `WELLS_HERMES_ROOT` 覆寫（測試用）。`name == "default"` → `<root>`；其他名稱須符合 `^[a-z0-9][a-z0-9_-]{0,63}$` 且 `<root>/profiles/<name>` 是既有資料夾（不跟隨 symlink 跳出 `<root>`）。**不讀 `HERMES_HOME`**（避免隨呼叫環境寫錯 profile），不建立 profile，`<profile>/skills` 不存在時拒絕並提示，不代為建立。
- 寫入位置：`<profile>/skills/wells/`（第一層，不放分類資料夾），內容 = 共用 `wells` skill 樹 + Hermes 專用參考檔 `references/hermes.md`（只在 Hermes 目標寫出），以及 F68 的 `.wells-managed.json` 標記。帳本記在 `<state_dir>/skills/ledger.json`，鍵包含 `hermes:<resolved profile path>`，不同 profile 各自追蹤。
- 衝突保護（`plan_sync` 新增檢查，全為唯讀掃描）：
  - `<profile>/skills/wells/` 存在但沒有 Wells 標記 → `conflict`，任何情況（含 `--force`）不碰。
  - profile skill 樹內任一處（含分類資料夾，深度上限 3）另有 frontmatter `name: wells` 的 `SKILL.md` → `blocked`，原因「Hermes would refuse two different `wells` skills in the same tier」。
  - `<profile>/skills/.bundled_manifest` 或 `<profile>/skills/.hub/` 中出現 `wells`（只比對名稱，不解析其他欄位）→ `blocked`。
  - 受管副本被手改 → `modified`，沿用 F68：預設跳過，`--force` 先備份再覆寫。
- 不讀、不寫 profile 內除 `skills/wells/` 以外的任何檔案；不讀 `config.yaml`、`.env`、`auth.json`、`.usage.json` 內容；不執行任何 `hermes` 指令。同步完成後只**印出**建議：`hermes curator lock wells`（防止 Hermes agent 改寫）與手動驗證指令 `hermes -p <profile> skills list`（或預設 profile 的 `hermes skills list`），由使用者自行決定。

實作時確定的細節（比上文更嚴格或更精確）：

- 帳本沿用 F68 的 `target_root` 鍵，值為解析後的 `<profile>/skills` 路徑，因此各 profile 自然分開；沒有另加 `hermes:` 前綴。
- profile 與 `skills` 路徑 `canonicalize` 後必須與指名的路徑**完全相同**；任何 symlink（包含指向同一 root 內其他 profile）一律拒絕。
- 沒有標記的舊版單檔 `wells` 副本在 Hermes 目標視為 `conflict`，不自動升級。
- `.hub/lock.json` 無法讀取或不是合法 JSON 時拒絕同步，不猜測。
- 指名的 `skills` 資料夾若同時是其他 agent 目標或 personal skills 資料夾則拒絕。
- `uninstall` 保留使用者自行加入受管資料夾的檔案並顯示警告。

### 外部呼叫者契約

- 新增唯讀指令 `wells discover [--json]`，一次回傳：`cli.path`（`current_exe`）、`cli.version`、`protocol_version`、`daemon.{running, version, socket, compatible}`、`state_dir`、`caller.{in_wells_session, session_id?}`、`agents`（可用的 agent preset 與是否在 `PATH`）、`sessions`（與 `wells ls --json` 相同欄位的摘要）。daemon 未執行時不自動啟動，`running: false`、`sessions: []`，結束碼 0；`--json` 欄位穩定並納入測試。
- 外部呼叫者的標準流程寫進共用參考檔 `references/external-callers.md`（所有目標都寫出）：`wells discover --json` → `wells run --bg --name <task> --cwd <worktree> <agent> …`（或 template）→ `wells wait <t> --state done,error,blocked,exited --timeout …` → `wells read <t>`／`wells logs <t> --json` → 呼叫者自行驗證（例如在 worktree 跑測試、`git log`）→ `wells rm --force <t>`。只操作自己建立的 session（以名稱前綴與 `wells.owner` 標籤辨識，F85 之前以名稱前綴為準）。
- 內建 skill description 擴充：除了「在 Wells 裡」之外，也涵蓋「要把工作交給 Wells／在 Wells 開 worker」的外部 agent；主檔加一段「If you are not inside Wells」指向 `references/external-callers.md`。doc_lint 覆蓋新參考檔。
- 不新增 JSON-RPC 方法；`discover` 由 CLI 組合既有 `server.status`、`session.list` 與本機檢查完成。

## Consequences

- **Positive**：Hermes（與任何外部 agent）有單一入口探索 Wells；Hermes skill 只寫進使用者指名的 profile，沿用 F68 已驗證的「手寫不碰、改過不覆寫、dry-run 不寫」保證；不需要執行 `hermes` 或修改其設定。
- **Trade-offs / Risks**：
  - Hermes 的 skill 索引只顯示 description 前約 60 字元（authoring guide），Wells 的長 description 會被截斷；觸發品質需在使用者機器上手動驗證，不納入自動測試。
  - 寫在 profile 本機 skill 目錄而非 external dir：若使用者對 `wells` 執行 `hermes curator adopt`，curator 可能合併／封存它；文件提示用 `hermes curator lock wells`／`pin`。
  - `.wells-managed.json` 會出現在 Hermes skill 資料夾內，Hermes 是否把它列為 supporting file 未驗證（見 F84 假設 A3）；若有副作用，改為只用帳本（不寫標記）並以 tree sha256 判斷受管。
  - 外部呼叫者沒有 `WELLS_SESSION_ID`，`wells send` 不套信封、worker 完成時沒有父工作通知；F84 以 `wells wait` 輪詢語意補足，事件推送留給 F85。
- **Verification**：
  - Unit：`resolve_hermes_profile`（default、具名、非法名稱、不存在、symlink 逃逸、`skills/` 缺漏）；`plan_sync` 對 Hermes 目標的 `create|unchanged|update|modified|conflict|blocked`（分類資料夾內同名、bundled manifest、hub）；`TargetId::Hermes` 不在 `ALL`、不受 `skills.json` 影響；`discover` 的 JSON 形狀（daemon 執行／未執行、in/out of session）。
  - Integration（`TestSandbox`，假的 `<sandbox>/hermes-root` 透過 `--hermes-root`，絕不碰真實 `~/.hermes`）：dry-run 不寫任何位元組；只寫入指名 profile、另一個 profile 位元組不變；手寫 `wells/` 與分類資料夾內同名 skill 被擋；手改受管副本預設跳過、`--force` 有備份；`uninstall` 只移除未修改副本；無 `WELLS_SESSION_ID` 的外部流程 `discover → run --bg（假 agent）→ wait → read → rm --force` 零孤兒。
