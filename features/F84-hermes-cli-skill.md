# F84 — Wells × Hermes：外部呼叫者 CLI 流程與指名 profile 的 Skill 安裝／同步

- **Status**: `done`（未經真實 Hermes 驗收，見「手動驗收紀錄」）
- **Dependencies**: F68（自訂 Skill 管理與同步：plan/apply、標記、帳本、`--force` 備份）、F70（Wells Skill 拆分與參考檔、doc_lint）、F82（信封語意：外部呼叫者不套信封）
- **ADR**: [ADR-0061](../docs/adr/ADR-0061-external-callers-and-hermes-skill-target.md)（延伸 ADR-0047）
- **後續**: F85（外部協作者信箱與事件）、F86（薄型 MCP）

## 目標

讓不在 Wells PTY 裡的 agent（以 Hermes 為第一個對象）不用猜就能用 Wells：探索 CLI 與 daemon、開一個專屬 worker、派工、等待、讀回、自行驗證、收尾。並且能把 Wells Skill 安裝／同步到**使用者明確指名的** Hermes profile，絕不碰其他 profile、Hermes 自帶或 hub 安裝的 skill、使用者手寫的檔案。完全沿用既有 Wells CLI 與 `wells-core::skills`，不另做一套 CLI。

## 範圍

### 1. `wells discover`（唯讀、新指令）
```
$ wells discover --json
{
  "cli": {"path": "/Users/me/.local/bin/wells", "version": "0.4.4"},
  "protocol_version": "…",
  "daemon": {"running": true, "version": "0.4.4", "socket": "/tmp/wells-501/daemon.sock", "compatible": true},
  "state_dir": "…",
  "caller": {"in_wells_session": false},
  "agents": [{"kind": "claude", "on_path": true}, {"kind": "codex", "on_path": true}, …],
  "sessions": [{"id": "…", "address": "t3", "name": "…", "state": "working", "labels": {…}}, …]
}
```
- daemon 未執行時不自動啟動：`running: false`、`sessions: []`、結束碼 0。版本不相容時 `compatible: false` 並附 `hint`（沿用 ADR-0008 的握手訊息）。
- 純文字輸出為人讀摘要；`--json` 欄位穩定（單元測試鎖形狀）。
- 不新增 JSON-RPC 方法，組合 `server.status`、`session.list` 與本機 `PATH` 檢查。

### 2. 外部呼叫者流程（文件 + 既有指令）
共用參考檔 `crates/wells-core/assets/skills/wells/references/external-callers.md`（所有 skill 目標都寫出）定義標準流程，全部用既有指令：
1. `wells discover --json` 確認 daemon 與版本；不相容時停下並回報，不自行重啟 daemon。
2. 在呼叫者自己建立的 git worktree 內開 worker：`wells run --bg --json --name <owner>-<task> --cwd <worktree> --agent claude -l wells.owner=<owner> -- claude …`（或 `wells template run`）。
3. 派工：首則訊息隨 `run`／template 送出，或 `wells send <t> "<task>"`（外部呼叫者不套信封，與人送相同）。
4. 等待：`wells wait <t> --state done,error,blocked,exited --timeout <s> --json`；`blocked` 代表 worker 需要人，呼叫者回報使用者，**不得**用 `wells reply`／`wells send --keys` 代答權限提示。
5. 讀回：`wells read <t>`、`wells logs <t> --json`；長結果請 worker 寫檔後讀檔。
6. 呼叫者自行驗證（在 worktree 跑測試、`git log`／`git diff`），不以 worker 自述為準。
7. 收尾：`wells rm --force <t>`；只對 `wells.owner=<owner>` 的 session 執行。
- 內建 `wells` skill description 擴充涵蓋「外部 agent 要把工作交給 Wells」；主檔新增「If you are not inside Wells」短段指向此參考檔。doc_lint 解析新參考檔所有 `wells` 指令。

### 3. Hermes skill 目標（`TargetId::Hermes`）
```
$ wells skill sync --only wells --target hermes --hermes-profile developer --dry-run
plan (dry run, nothing written)
  create    wells   ~/.hermes/profiles/developer/skills/wells   0.4.4 (+ references/hermes.md)
summary: 1 create
next (manual, optional): hermes -p developer curator lock wells
                         hermes -p developer skills list
```
- 必須帶 `--hermes-profile <name>`；沒有就拒絕（結束碼 2），不猜、不讀 `HERMES_HOME`、不列舉 profile 後自選。
- `default` → `~/.hermes`；具名 → `~/.hermes/profiles/<name>`（必須已存在）；`--hermes-root`／`WELLS_HERMES_ROOT` 只供測試與非標準安裝。
- `<profile>/skills` 不存在時拒絕，不建立。只寫 `<profile>/skills/wells/`（共用樹 + `references/hermes.md` + `.wells-managed.json`）。
- 衝突：無標記的 `wells/` → `conflict`（`--force` 也不碰）；skill 樹內其他位置（含分類資料夾）有 `name: wells` → `blocked`（Hermes 會拒絕同層同名）；`.bundled_manifest`／`.hub/` 有 `wells` → `blocked`；手改受管副本 → `modified`（預設跳過，`--force` 先備份到 `<state_dir>/skills/backups/<ts>/`）。
- 新增 `wells skill status --target hermes --hermes-profile <p> [--json]` 與 `wells skill uninstall --target hermes --hermes-profile <p> [--dry-run]`（只移除未修改的受管副本，modified 保留並說明）。
- `TargetId::Hermes` 不在 `TargetId::ALL`、不受 `skills.json` 目標開關、F68 auto-sync、F70「Install for all agents」與升級橫幅影響。App 介面不在本 feature 範圍。
- `references/hermes.md` 內容：Hermes 透過 `terminal` 工具呼叫 `wells`（依 Hermes authoring guide 的 `terminal(command="wells …", timeout=…)` 寫法）、以 Hermes profile 名稱當 `wells.owner`、不要對 Wells 呼叫 `hermes` 指令、不要把 Wells 的 shell 輸出當成已送達 Hermes 的訊息（F85 前沒有推送）。

## 不在範圍內

- 執行或包裝任何 `hermes` 指令（含 `hermes skills install`、`curator lock`）；修改 Hermes `config.yaml`、`skills.external_dirs`、`.usage.json`。
- 自動偵測 Hermes profile、一次同步到所有 profile、App 內的 Hermes 目標介面。
- 事件推送、外部協作者身分與信箱（F85）；MCP（F86）。
- 把 personal／project 自訂 skill 同步到 Hermes（只同步內建 `wells`；之後若需要另開 feature）。
- 真實 Hermes 端到端驗收自動化（只列手動驗收清單）。

## 權限與安全邊界

- 檔案系統寫入只限 `<指名 profile>/skills/wells/` 與 Wells 自己的 state 目錄（帳本、備份）。
- 對 profile 其他位置只做名稱層級的唯讀掃描（目錄名、`SKILL.md` frontmatter 的 `name`、`.bundled_manifest`／`.hub/` 是否含 `wells`）；不讀 `auth.json`、`.env`、`config.yaml`、`*.lock`、`.usage.json`、記憶、對話紀錄。
- 拒絕 symlink 逃逸（profile 與 skills 路徑 `canonicalize` 後必須在 `<root>` 內）；寫入沿用 F68 的逐檔原子寫入與路徑元件檢查。
- 外部流程文件明令：只操作 `wells.owner=<owner>` 的 session；不得代答權限提示；不得關閉、送訊息給使用者的其他 session。F84 階段這是**文件約束**，由 F85 的協作者範圍檢查在 daemon 端強制。

## 驗收條件（可測試）

1. `wells discover --json` 在 daemon 執行／未執行、在 Wells session 內／外四種情況輸出固定欄位，未執行時不啟動 daemon。
2. 沒帶 `--hermes-profile` 的 `--target hermes` 被拒絕且不寫任何檔案。
3. `--dry-run` 前後整個假 Hermes root 的檔案樹與位元組完全相同。
4. 同步只改變指名 profile 的 `skills/wells/`；同一 root 下其他 profile、`<root>/skills` 位元組不變。
5. 預放手寫 `skills/wells/`、或 `skills/software-development/wells/SKILL.md`（`name: wells`）、或 `.bundled_manifest` 含 `wells` → 對應 `conflict`／`blocked`，`--force` 後仍不變，結束碼 1。
6. 手改受管副本 → `modified` 跳過；`--force` 後備份存在、內容更新；`uninstall` 保留 modified、移除未修改副本。
7. 寫出的 `SKILL.md` 通過 Hermes frontmatter 規則的 Wells 端複製檢查（`---` 開頭、YAML mapping、`name`、`description` ≤ 1024、body 非空）。
8. 外部流程整合測試：無 `WELLS_SESSION_ID` 的呼叫者 `discover → run --bg（假 agent）→ wait → read → rm --force`，worker 回報 `done` 後可讀回，結束時零孤兒、零殘留。
9. `wells skill sync`（未指名 Hermes）、auto-sync、`Install for all agents` 都不碰假 Hermes root。
10. doc_lint 涵蓋 `external-callers.md` 與 `hermes.md`，指令皆可解析。

## 測試策略（AGENTS.md §3）

- **Unit（`wells-core::skills`、`wells-cli`）**：`resolve_hermes_profile` 全部分支；Hermes 目標的 `plan_sync` 狀態矩陣（create／unchanged／update／modified／conflict／blocked × 第一層／分類資料夾／bundled／hub）；`TargetId::Hermes` 與 `ALL`、`skills.json` 隔離；frontmatter 相容檢查；`discover` JSON 形狀（以假 status/list 結果組裝）；CLI 參數解析（缺 profile、非法名稱）。預估 40～60 個案例，皆為純記憶體或 tempdir。
- **Integration（`crates/wells-cli/tests/hermes_skill_cli.rs`、`external_caller_cli.rs`，皆用 `TestSandbox`）**：
  1. 假 Hermes root（`<sandbox>/hermes-root/{skills,profiles/dev/skills,profiles/other/skills}`）上的 dry-run／sync／status／uninstall（驗收 2–6、9）。
  2. 外部呼叫者流程以 harness 既有假 agent 執行（驗收 8），用 `wait_until`／`wait_for_output`，不 sleep。
  3. `discover` 在 daemon 停止與執行時各一次（驗收 1）。
- **絕不**執行真實 `hermes`／`claude`／`codex`；HOME、`WELLS_HERMES_ROOT`、`WELLS_STATE_DIR`、`WELLS_CONFIG_DIR`、`WELLS_SKILLS_DIR` 全指向沙盒；不碰真實 `~/.hermes`、`~/.claude`、`~/.config`、`~/Library`、Keychain、網路。
- **手動驗收（不入 CI，需使用者同意後在其機器執行）**：對使用者指定的 profile 執行 dry-run → sync，再由使用者執行 `hermes -p <profile> skills list` 確認 `wells` 出現且無 ambiguity 警告；在 Hermes 對話中請它「用 Wells 開一個 worker 做 X」觀察是否載入 skill 並照外部流程操作。結果記錄於本文件「手動驗收紀錄」。

## Hermes：已驗證事實 vs. 未驗證假設

### 已驗證（2026-12-27，本機唯讀檢查）
| # | 事實 | 來源 |
| :--- | :--- | :--- |
| V1 | `hermes` 是 shell wrapper，exec `~/.hermes/hermes-agent/.hermes/bin/hermes`；版本 `Hermes Agent v1.1.1 (2026.9.24)`，git 安裝，Python 3.14 | `file`／`readlink ~/.local/bin/hermes`、`hermes --version` |
| V2 | 有 `skills`（trust/install/list/uninstall/…）、`profile`、`mcp`、`webhook`、`hooks`、`curator`、`kanban`、`send`、`peer` 子指令；全域 `-s/--skills` 可預載 skill；`-p <profile>` 選 profile | `hermes --help`、`hermes skills --help`、`hermes profile --help`、`hermes peer --help`（範例 `hermes -p <bot> chat`） |
| V3 | 本機 skill 目錄 = `<HERMES_HOME>/skills`；預設 profile 根為 `~/.hermes`，具名 profile 為 `~/.hermes/profiles/<name>` | `hermes_constants.py::get_skills_dir`、`profile_layout_root` |
| V4 | 本機有 profile `developer`、`hermes-chitchat`、`market-bot`；`developer/skills` 同時有第一層 skill（如 `agy-delegation/SKILL.md`）與分類資料夾（如 `software-development/…`），並有 `.bundled_manifest`、`.hub`、`.usage.json`、`.archive` 等隱藏項 | `ls`（只列名稱） |
| V5 | 同層兩個不同內容的同名 skill 會被拒絕；優先序 project > local > `skills.create_dir` > `skills.external_dirs` | `agent/skill_utils.py` |
| V6 | 專案層 skill（`<repo>/.hermes/skills`、`<repo>/.agents/skills`）只在 repo 列入 `skills.trusted_project_dirs`（`hermes skills trust`）後載入 | `agent/skill_utils.py`、`hermes skills --help` |
| V7 | curator 只自動處理 `created_by: agent` 的 skill；無標記的本機 skill 為 unmanaged，需 `hermes curator adopt` 才交給 curator；`curator lock` 禁止 agent 修改 | `tools/skill_usage.py`、`hermes curator --help` |
| V8 | frontmatter 驗證：`---` 開頭、YAML mapping、`name`、`description`（≤ 1024）、body 非空；索引顯示 description 約 60 字元 | `optional-skills/software-development/hermes-agent-skill-authoring/SKILL.md` |
| V9 | 官方文件站存在 Skills System 頁面，提到可設定額外 skill 目錄 | [Skills System](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills)（搜尋結果摘要，未逐段核對） |

### 未驗證假設
| # | 假設 | 影響與處理 |
| :--- | :--- | :--- |
| A1 | Hermes 會在下一個 session 自動索引新放進 `<profile>/skills/wells/` 的 skill，不需重啟 gateway | 手動驗收確認；若需重啟，參考檔說明 |
| A2 | Wells 長 description 在 Hermes 索引被截到約 60 字元後仍能觸發 | 手動驗收；必要時在 `references/hermes.md` 建議使用者以 `hermes -s wells` 預載 |
| A3 | `.wells-managed.json` 與 `references/` 在 Hermes skill 資料夾內不造成錯誤或警告 | 手動驗收；若有問題改為只用帳本判斷受管 |
| A4 | Hermes `terminal` 工具環境的 `PATH` 找得到 `wells` | 參考檔要求先 `wells discover`，失敗時用絕對路徑 |
| A5 | 本機 Hermes 版本的上述原始碼行為與官方文件一致、後續版本不變 | 每次 Hermes 大版本升級重跑手動驗收 |

## 已決定事項（Decided (default, reviewable)，2026-12-27）

使用者或 Friday 可在審查時推翻：

1. **Personal／project skill 同步到 Hermes**：延後，屬本 feature 非目標；`--target hermes` 只接受內建 `wells`。
2. **`wells skill uninstall`**：保留為 Hermes 目標的新指令（既有 CLI 沒有逐目標移除），只移除未修改的受管副本。

## Definition of Done

- [x] ADR-0061 狀態改為 Accepted
- [x] `wells discover [--json]` 完成
- [x] `references/external-callers.md`、`references/hermes.md` 與主檔「If you are not inside Wells」段落；description 擴充；doc_lint 涵蓋
- [x] `TargetId::Hermes` 與 `--hermes-profile`／`--hermes-root`、`skill sync|status|uninstall` 完成，衝突保護與 dry-run 符合驗收 2–6、9
- [x] 單元與 `TestSandbox` 整合測試通過；pre-commit（fmt、clippy、unit、integration）通過
- [x] 手動驗收清單交給使用者；未完成真實 Hermes 端到端前，本文件明示「未經真實 Hermes 驗收」

## 實作紀錄

- `wells discover --json` 的欄位以 `docs/plan/F84-F86-interfaces.md` §1 為準：session 帶 `owner`（來自 `wells.owner` 標籤）而不是整個 `labels`；agent 另帶 `binary`。
- `compatible: true` 但只有 build 不同時仍會帶 `hint`；daemon 連得上但列不出 session 時，`hint` 說明原因、`sessions` 為空。
- 比 ADR 初稿更嚴格的安全細節記在 ADR-0061「實作時確定的細節」。

## 手動驗收紀錄

**未經真實 Hermes 驗收。** 以下步驟需使用者同意後在自己的機器執行，結果記錄在此：

1. `wells skill sync --only wells --target hermes --hermes-profile <profile> --dry-run`，確認路徑是想要的 profile。
2. 去掉 `--dry-run` 再執行一次；`wells skill status --target hermes --hermes-profile <profile>` 顯示為最新。
3. `hermes -p <profile> skills list` 出現 `wells`，沒有同名或 supporting file 警告（假設 A1、A3）。
4. 開新的 Hermes 對話，請它「用 Wells 開一個 worker 做 X」，確認它載入 skill、先跑 `wells discover`，並照外部流程等待、讀回、驗證、收尾（假設 A2、A4）。
5. `wells skill uninstall --target hermes --hermes-profile <profile>` 後，profile 其他內容不變。
