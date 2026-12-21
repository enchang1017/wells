# F70 — Wells Skill 拆分與升級提示

- **Status**: `pending`
- **Dependencies**: F42, F50, F68, F69
- **ADR**: [ADR-0047](../docs/adr/ADR-0047-skills-workflows-and-sync.md)
- **備註**：內建 `wells` 不受 F68 的「Auto-sync personal skills」影響，升級一律經由下列提示由使用者確認。

## 目標

把 492 行的 Wells Skill 拆成短的主檔加參考檔，agent 需要時才讀細節；doc_lint 繼續涵蓋每一個檔案。Wells 升級後能分辨「已安裝的 skill 是舊版」與「使用者改過」，在 App 與 CLI 提示更新，不覆寫使用者改過的內容。

## 範圍

### 檔案結構
```
crates/wells-core/assets/skills/wells/
├── SKILL.md                        # ≤ 150 行
└── references/
    ├── teams.md                    # 原 §1 Team Lead、recipe
    ├── waiting-and-io.md           # 原 §2 wait、read、send、events
    ├── sub-agents.md               # 原 §5 run --parent、template、supervise、deliver
    ├── layout-and-desktop.md       # 原 §6 Space、分頁、分割、wells desktop
    ├── notifications-and-cleanup.md# 原 §3、§7、§8
    ├── history-and-revive.md       # 原 §4
    ├── api.md                      # 原 §9 結構化 API
    └── workflows.md                # F69：內建 workflow 與 wells workflow run
```
主檔內容：frontmatter（`name: wells`、精簡後的 description）、一段用途說明、Agent Operating Rules（原 §11）、最常用的指令（`run`、`team create|spawn|status`、`wait`、`read`、`send`、`report`、`supervise`、`attention`、`workflow run`）、參考檔索引表（「需要做 X 時讀 references/Y.md」）、Discovery & Setup（原 §10，改為 `wells skill sync`）。

### doc_lint 與內容測試
- `wells-core::skills::builtin` 提供 `WELLS_SKILL_FILES: &[(&str, &str)]`；doc_lint 逐檔解析所有 `wells` 指令，失敗訊息帶檔名。
- 原本 `embedded_skill_covers_f42_workflow_sections` 改為檢查每個標題與關鍵字出現在任一檔案中。
- 新增：主檔 ≤ 150 行；主檔連到每個參考檔、每個連結都存在、沒有孤立檔；總指令數仍 > 60；參考檔沒有 frontmatter。
- `wells skill print` 印主檔；`wells skill print --file references/api.md` 印單一參考檔；`--all` 依序印全部（給不支援資料夾 skill 的 agent）。

### 版本與狀態
- 標記檔 `.wells-managed.json` 的 `version` 與 `tree_sha256`（F68）。`wells skill status` 狀態：`up_to_date`、`outdated`、`modified`、`missing`、`unmanaged`。
- `LEGACY_WELLS_SKILL_SHA256` 收錄 0.1.x、0.2.0 發行的單檔 SKILL.md 雜湊；舊版單檔安裝升級後，`references/` 被建立、狀態為 up_to_date。
```
$ wells skill status
wells (built-in 0.3.0)
  agents  ~/.agents/skills/wells           outdated  (installed 0.2.0)
  claude  ~/.claude/skills/wells           modified  (edited after 0.2.0; not updated automatically)
  codex   ~/.codex/skills/wells            up_to_date
  agy     ~/.gemini/antigravity/skills/wells  missing
run `wells skill sync --only wells` to update outdated copies; use --force to back up and replace modified ones
```

### 升級提示（App）
- 啟動時與 F50 更新重啟後，在背景以 `plan_sync` 計算內建 `wells` 在已啟用目標的狀態；判斷由純函式 `skill_notice(statuses, dismissed_version, current_version)` 決定。
- 有 `outdated`：頂部橫幅（沿用 `render_top_warning`，`skills-update-banner`）：「Wells skill is out of date for Shared, Claude Code (installed 0.2.0, current 0.3.0).」按鈕 Update（`skills-update-banner-apply`，只同步 outdated 的目標）、Review（`skills-update-banner-review`，打開 Settings › Skills 並選取 `wells`）、Later（`skills-update-banner-later`，記下 `skills_notice_dismissed_version`）。
- 只有 `modified`：不顯示橫幅，Settings › Skills 的 `wells` 列顯示 edited 與「Replace with 0.3.0…」（先備份，需確認）。
- 全部 `missing`：不顯示橫幅；Settings › Skills 顯示 Install。
- Team 工作區既有的 `wells skill print` 提示改為 `wells skill sync --only wells`。

### 升級提示（CLI）
`wells update apply` 完成後，若內建 `wells` 有 outdated 目標，多印一行 `Wells skill is out of date in 2 agent folders: run wells skill sync --only wells`。不自動同步。

## 不在範圍內

自動同步（無論 App 或 CLI）；拆分內建 workflow 以外的其他文件；翻譯 Wells Skill；依 agent 種類產生不同版本的 skill。

## Definition of Done

- [ ] Wells Skill 拆成主檔＋8 個參考檔，內容與現行版本等價（沒有遺漏的指令或章節）
- [ ] doc_lint 涵蓋所有檔案，並有長度、連結與孤立檔檢查
- [ ] `wells skill print --file|--all`；`status` 的五種狀態與文字／JSON 輸出
- [ ] `LEGACY_WELLS_SKILL_SHA256` 含所有已發行版本，並有測試防止發行時漏加
- [ ] App 升級橫幅、Settings › Skills 的 Replace／Install；CLI `wells update apply` 提示
- [ ] 發行流程（README 的發行段落或 `scripts/` 內的發行腳本）加入「更新 LEGACY 雜湊」步驟
- [ ] 單元、GPUI headless 與 TestSandbox 測試通過，`./scripts/verify.sh` 全綠

## 測試計畫

- **Unit**：doc_lint 每檔；主檔行數；連結存在、無孤立檔、參考檔無 frontmatter；所有原 F42 章節關鍵字仍存在；`print --file` 拒絕 `../` 與不存在的檔；`skill_notice` 的所有組合（outdated、modified、missing、混合、已 Later 同版本、Later 舊版本）；舊版雜湊接管後 `update` 寫入 `references/`。
- **GPUI headless**：預放 outdated 副本 → 橫幅出現；Update 後檔案更新、橫幅消失、modified 的副本位元組不變；Later 後重開不再顯示，版本提升後再顯示；只有 missing 時無橫幅。
- **TestSandbox（`crates/wells-cli/tests/skills_upgrade_cli.rs`）**：
  1. 沙盒 HOME 預放 0.2.0 單檔 `wells/SKILL.md` → `status` 為 outdated → `sync --only wells` 後為 up_to_date、`references/` 齊全、`print --all` 與磁碟內容一致。
  2. 預放手改過的 `wells/SKILL.md` → `sync` 跳過（結束碼 1）、`--force` 後備份存在。
  3. `wells update apply`（F50 測試用的本機 feed fixture）完成後輸出提示行且未寫入任何 skill 目錄。
- 不執行任何真實 agent CLI；不讀取使用者真實的家目錄。
