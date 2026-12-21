# F69 — Workflow Skill：內建多 Agent 工作流

- **Status**: `pending`
- **Dependencies**: F16, F36, F58, F66, F68
- **ADR**: [ADR-0047](../docs/adr/ADR-0047-skills-workflows-and-sync.md)

## 目標

一個 workflow＝給 lead 的 skill＋說明要起哪些 agent 的 Team Recipe。使用者從 App 啟動器或 `wells workflow run <name>` 一鍵起隊，lead 依 skill 帶隊。內建四個 workflow；使用者自訂的 workflow 放在 F68 的 personal／project skills 目錄，格式相同。

## 範圍

### 格式（沿用既有格式，不另立 DSL）
```
crates/wells-core/assets/skills/
├── wells-parallel/
│   ├── SKILL.md
│   ├── workflow.json
│   ├── team.json
│   └── templates/worker.md
├── wells-write-review/
│   ├── SKILL.md
│   ├── workflow.json
│   ├── team.json
│   └── templates/{implementer.md, reviewer.md}
├── wells-bug-hunt/
│   ├── SKILL.md
│   ├── workflow.json
│   ├── team.json
│   ├── templates/investigator.md
│   └── references/evidence-report.md
└── wells-issue-to-pr/
    ├── SKILL.md
    ├── workflow.json
    └── team.json
```
- `workflow.json`：`schema`、`title`、`recipe`（相對路徑）、`worktree`（`none|team|member`）、`requires`（`git`、`jira`）、`inputs`（`name`、`required`、`default`、`choices`、`pattern`、`description`）。
- `team.json`：既有 `TeamRecipe`。`TeamRecipeMember` 新增 `template`（先找 workflow 的 `templates/`，再 project、personal 範本）；字串值中可用 `{{input}}` 與 `{{slug}}`。`wells team up` 也支援 `template`。
- 首訊息：worker＝範本本文＋task（F36 首訊息機制）；lead＝SKILL.md 本文＋Inputs＋Team＋workflow 資料夾路徑。
- 自訂 workflow：任何含 `workflow.json` 的 personal／project skill。專案 workflow 需 F68 的信任才可執行。`wells`／`wells-*` 名稱保留，自訂 workflow 不能覆寫內建。

### 內建 workflow 範例：`wells-write-review/SKILL.md`（節錄）
```markdown
---
name: wells-write-review
description: >-
  Implement a change and have a second agent, possibly from another provider,
  review it in rounds until it is approved. Use when started by
  `wells workflow run wells-write-review` or when asked for a write + review loop.
---

# Write + review

You are the implementer and team lead. The reviewer is already running in the
same worktree (see "## Team" below).

1. Implement the task. Run the tests. Commit locally.
2. Ask for review: `wells team msg <team> reviewer "Round 1 ready: <summary>"`.
3. Wait: `wells wait reviewer --state blocked,done,error,exited --timeout 1800`.
4. Read the reply. If it starts with `APPROVED`, report done. Otherwise fix each
   numbered item, commit, and start the next round.
5. After `max_rounds` without approval: `wells report --state needs_you --message "<open issues>"`.

Never push, open a pull request, or edit Jira. The user does that in Wells.app.
```
（實作時 SKILL.md 內每個 `wells` 指令都會被 doc_lint 以真實 clap 解析。）

### 四個內建 workflow
| 名稱 | 輸入 | 起隊 | 結束條件 |
| --- | --- | --- | --- |
| `wells-parallel` | `task`*、`workers`（3，1–6）、`worker_agent`（claude） | lead；worker 由 lead 以 `wells team spawn --worktree --task` 動態啟動 | 所有子任務在本機以 `--no-ff` 合併到 `wells/<team>/integration`（從起始分支建立，在獨立 worktree）；lead 回報整合分支與各 worker 摘要，由使用者決定是否合併到起始分支；worker worktree 清除；不 push |
| `wells-write-review` | `task`*、`implementer`（claude）、`reviewer`（codex）、`max_rounds`（3） | lead＝implementer、worker＝reviewer，共用一個 team worktree | reviewer 回 `APPROVED`，或到上限後轉 needs_you |
| `wells-bug-hunt` | `symptom`*、`hypotheses`（3，2–5）、`agents`（claude,codex） | lead；每個假設一個 investigator（各自 worktree，只讀、可加暫時 log） | lead 依證據宣告根因並詢問是否修正 |
| `wells-issue-to-pr` | `issue`*（Jira key） | lead；worktree 與 team 名稱沿用 F58（`<KEY>-<slug>`、team＝key） | 測試通過、本機 commit 後執行 `wells desktop run git.create_pr`（只打開 App 的確認面板）；Jira 寫入只能在 App 確認 |

`wells-issue-to-pr` 需要把 F58 的工單讀取與 worktree 建立從 `wells-app::issues` 移到 `wells-core`，CLI 與 App 共用。

### CLI
```
$ wells workflow ls
NAME                SCOPE     TITLE                    INPUTS
wells-parallel      built-in  Parallel implementation  task*, workers, worker_agent
wells-write-review  built-in  Write + review           task*, implementer, reviewer, max_rounds
wells-bug-hunt      built-in  Bug investigation        symptom*, hypotheses, agents
wells-issue-to-pr   built-in  Jira issue to PR         issue*
triage              project   Weekly triage            area   (untrusted)

$ wells workflow run wells-write-review --task "Add retry to the webhook sender" --input reviewer=codex --dry-run
workflow  wells-write-review (built-in)
team      write-review-add-retry-to-the-webh
worktree  /Users/me/src/api/.worktrees/wells-write-review-add-retry-to-the-webh (new, branch wells/write-review-add-retry-to-the-webh/team)
lead      implementer  claude  template implementer  first message 3.4 KiB (arg)
worker    reviewer     codex   template reviewer     first message 0.9 KiB (arg)
dry run: nothing started

$ wells workflow run wells-write-review --task "Add retry to the webhook sender"
started team write-review-add-retry-to-the-webh (t4): implementer t5, reviewer t6
watch: wells team status write-review-add-retry-to-the-webh
```
`wells workflow show <name> [--input …]` 印出同樣的計畫與完整首訊息。輸入錯誤在啟動任何 session 前失敗（結束碼 2）；未受信任的專案 workflow 回錯誤並附 `wells skill trust` 指令（結束碼 1）。

### App
- **啟動器**（`ui/launcher.rs`）：Agent／Workflow 切換（`launcher-mode-workflow`）；workflow 清單（`launcher-workflow-<i>`，顯示範圍、標題、untrusted）；依 `inputs` 產生欄位（文字框或下拉，`launcher-workflow-input-<name>`，必填標記）；起隊預覽（`launcher-workflow-preview`：成員、agent、worktree 路徑、未安裝的 agent CLI 以灰色說明）；Start（`launcher-workflow-start`）。新分頁沿用 `LaunchIntoPane`。
- **工單浮層**：Start ▶ 旁新增「Start with workflow…」（`issues-start-workflow`），打開啟動器並預填 `wells-issue-to-pr` 的 `issue`。
- **桌面動作**：`workflow.open`（可選 `name` 與 `input.<k>` 參數；只打開並預填啟動器，不直接啟動）。

## 不在範圍內

條件、迴圈或步驟 DSL；workflow 之間互相呼叫；自動 push、自動建立 PR、自動寫 Jira；遠端機器上的 workflow；workflow 執行歷史與統計（沿用 `wells history` 與 Team 記錄）。

## Definition of Done

- [ ] `wells-core::skills::workflow`：解析、輸入驗證與代入、起隊計畫；`TeamRecipeMember.template`；`wells team up` 相容
- [ ] 四個內建 workflow 的 SKILL.md、workflow.json、team.json、範本完成，所有 `wells` 指令通過 doc_lint
- [ ] F58 的工單讀取與 worktree 建立移到 `wells-core`，App 行為不變
- [ ] `wells workflow ls|show|run`（含 `--dry-run`、`--json`）完成
- [ ] 啟動器 Workflow 模式、工單浮層的 Start with workflow、`workflow.open` 動作完成
- [ ] Wells Skill 加入 workflow 說明（F70 拆分後放在 `references/workflows.md`）
- [ ] 單元、GPUI headless 與 TestSandbox 測試通過，`./scripts/verify.sh` 全綠

## 測試計畫

- **Unit**：`workflow.json` 各欄位與錯誤（缺 recipe、未知 schema、`worktree` 值、輸入重複）；必填、default、choices、pattern；代入只在字串值、值中的 `{{x}}` 不再展開、JSON 特殊字元不破壞結構、未知變數失敗；`{{slug}}` 規則；代入後 `TeamRecipe::validate`；`template` 解析順序（workflow > project > personal、找不到時的錯誤）；lead／worker 首訊息組裝；`worktree: team` 讓沒有 cwd 的成員共用；四個內建 workflow 都能以預設值產生計畫；專案 workflow 未信任時拒絕；內建檔案 doc_lint。
- **GPUI headless**：啟動器列出 workflow 與欄位、必填未填時 Start 停用、預覽內容、Start 送出 `LaunchIntoPane`（假 CLI）；工單浮層預填 issue；`desktop run workflow.open` 不啟動任何 session。
- **TestSandbox（`crates/wells-cli/tests/workflow_cli.rs`，暫存 git 倉庫，PATH 只有假 `claude`／`codex` 與 `/usr/bin:/bin`）**：
  1. `wells-write-review` 起隊：team 有 lead＋reviewer、兩者 cwd 為同一個新 worktree、假 CLI 收到的最後一個參數包含 SKILL.md 標題與 task。
  2. `--input reviewer=gemini` 不在 PATH → 啟動前失敗，daemon 沒有任何 session，也沒有建立 worktree。
  3. `wells-parallel` 只啟動 lead，首訊息含 `workers` 值與整合分支名稱 `wells/<team>/integration`；lead 照指示 `team spawn --worktree` 時 worker 有獨立 worktree；起始分支的 HEAD 不變。
  4. 專案 workflow 未信任時被拒，信任後可執行；名為 `wells-parallel` 的專案 workflow 被標示 invalid，`wells workflow run wells-parallel` 仍執行內建版本。
  5. `wells-issue-to-pr` 以假 Jira（loopback HTTP fixture）與假 CLI：worktree 名稱為 `<KEY>-<slug>`、team 名稱為 key；沒有任何 `git push` 或 `gh` 呼叫。
  6. `wells team up` 讀取含 `template` 的 recipe。
- 結束時零孤兒程序、零 `/tmp/w-*` 殘留；不執行真實 agent CLI、不連網。
