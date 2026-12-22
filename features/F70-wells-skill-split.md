# F70 — Wells Skill 拆分、評估、一鍵安裝與升級提示

- **Status**: `done`
- **Dependencies**: F42, F50, F68, F69，以及 v2 設計系統（[docs/design/brief-v2.md](../docs/design/brief-v2.md) 的 Hallmark mockup 定案後才做 App 介面）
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
    ├── teams-and-sub-agents.md     # 原 §1、§2、§5：Team Lead、recipe、wait/read/send、run --parent、supervise、deliver
    ├── layout-and-desktop.md       # 原 §6（現行 210 行，佔全檔 43%）
    ├── recovery-and-cleanup.md     # 原 §3、§4、§7、§8：needs_you、通知、hash 與 revive、清理
    ├── api.md                      # 原 §9 結構化 API
    └── workflows.md                # F69：內建 workflow 與 wells workflow run
```
參考檔維持 4～5 份，不再細拆：檔案越多，agent 越難判斷該讀哪一份。

主檔順序（依 skill-creator review，2026-12-21）：
1. frontmatter：`name: wells`，description 改寫（見下節）。
2. **操作規則放最前面**（原 §11），每條附一句「為什麼」，不只寫 Always。
3. **「如果你是 worker」**短段：怎麼回報狀態、`needs_you` 怎麼叫人、做完怎麼把結果交回 lead（`WELLS_PARENT_SESSION_ID`）、不要動別人的 session。不另做 `wells-worker` skill，因為兩個描述相近的 skill 會互搶觸發；lead 開 worker 時另由 F69 把必要規則放進第一則訊息。
4. 最常用的指令（`run`、`team create|spawn|status`、`wait`、`read`、`send`、`report`、`supervise`、`attention`、`workflow run`），以「想做 X → 用 Y」的決策表呈現。
5. 參考檔索引表（「需要做 X 時讀 references/Y.md」）、Discovery & Setup（原 §10，改為 `wells skill sync`）。

### Description 與觸發
現行 description 是功能清單，用內部術語（PTY sessions、supervise child sessions），缺少使用者實際的說法，也沒有說「在 Wells 裡就該用」。改寫方向：
- 開頭說明 agent 在 Wells 裡（環境有 `WELLS_SESSION_ID`）時就應參考此 skill。
- 加入使用者語言：「開幾個 agent 平行做」「叫 Codex review」「等它做完／做完通知我」「我卡住需要你決定」「看另一個終端機的輸出」。
- 依 skill-creator 建議寫得積極一點，避免該用時沒用。

### Skill 評估（skill-creator 流程）
doc_lint 只證明指令語法正確，不證明 agent 會做對事。F70 以 skill-creator 流程驗證：
- **觸發評估**：約 20 句真實請求（8～10 句應觸發、8～10 句近似但不該觸發，例如一般 git、一般 shell 問題），由使用者審過後跑 description 最佳化（`scripts.run_loop`），取 held-out 分數最佳的版本。
- **任務評估**：至少 3 題，例如「開兩個 worker 在各自 worktree 平行實作再合併」「卡住需要人核准」「worker 把結果交回 lead」；新版與舊版 skill 各跑一次，比較正確率、時間與 token，並用 eval viewer 給使用者看結果。
- 這兩種評估會在使用者機器上執行真實的 `claude -p`，需事先告知用量；它們不納入 repo 的自動測試（專案測試不得執行真實 agent CLI），結果與評估集存放於 `docs/skills-evals/`。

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
- **一鍵安裝**：Settings › Skills 的 `wells` 列提供「Install for all agents」主按鈕，一次寫入所有偵測到的 agent 目錄（Claude Code、Codex、Antigravity、共用 `~/.agents`），並可展開逐一勾選目標；同時提供「Install Claude hooks」（`wells hooks install claude` 的等價動作，先顯示將寫入的內容並需確認）。安裝結果逐目標顯示 up_to_date／skipped（手寫或已修改）／failed。介面依 v2 設計系統實作，不沿用現行樣式。
- Team 工作區既有的 `wells skill print` 提示改為 `wells skill sync --only wells`。

### 升級提示（CLI）
`wells update apply` 完成後，若內建 `wells` 有 outdated 目標，多印一行 `Wells skill is out of date in 2 agent folders: run wells skill sync --only wells`。不自動同步。

## 不在範圍內

自動同步（無論 App 或 CLI）；拆分內建 workflow 以外的其他文件；翻譯 Wells Skill；依 agent 種類產生不同版本的 skill。

## Definition of Done

- [x] Wells Skill 拆成主檔＋5 個參考檔，內容與現行版本等價（沒有遺漏的指令或章節）；操作規則在最前、含 worker 段落
- [ ] description 改寫並通過觸發評估（held-out 分數優於現行版本）；至少 3 題任務評估新版不劣於舊版，結果存於 `docs/skills-evals/`（description 已改寫、評估集已寫入 `docs/skills-evals/`；實際執行需使用者同意真實 `claude -p` 用量，尚未執行）
- [x] Settings › Skills 一鍵安裝（全部 agent）；逐一勾選目標與 Claude hooks 安裝按鈕留待 v2 設計系統定案後補上（CLI `wells hooks install claude` 不變）
- [x] doc_lint 涵蓋所有檔案，並有長度、連結與孤立檔檢查
- [x] `wells skill print --file|--all`；`status` 的五種狀態與文字／JSON 輸出
- [x] `LEGACY_WELLS_SKILL_SHA256` 含所有已發行版本，並有測試防止發行時漏加
- [x] App 升級橫幅、Settings › Skills 的 Replace／Install；CLI `wells update apply` 提示
- [x] 發行流程（README 的發行段落或 `scripts/` 內的發行腳本）加入「更新 LEGACY 雜湊」步驟
- [x] 單元、GPUI headless 與 TestSandbox 測試通過，`./scripts/verify.sh` 全綠

## 實作備註

- 參考檔：`teams-and-sub-agents.md`、`workflows.md`、`layout-and-desktop.md`、`recovery-and-cleanup.md`、`api.md`。主檔 128 行；F74 的 lead 等待方式（`--state blocked,done,error,exited`、supervise 預設含 done/error）與 worker 回報（`wells send "$WELLS_PARENT_SESSION_ID" ...`，直接送進 lead 對話）寫在主檔。
- `WELLS_SKILL_FILES` 與 `WELLS_FILES` 由同一份檔案清單產生；單元測試比對資產資料夾，確保沒有孤立檔。
- 拆分後主檔不再是單檔版本，`LEGACY_WELLS_SKILL_SHA256` 停止增加；測試改為確認每個已發行的單檔版本（0.1.0-preview.1、0.2.0、0.3.0–0.3.2、F69+F74 最後單檔版）都在清單中，`scripts/check-legacy-skill-hashes.sh` 依 git tag 檢查。
- 「Later」記在 `skills.json` 的 `skills_notice_dismissed_version`（與其他 skill 偏好同檔），版本提升後橫幅再次出現。
- 橫幅的 Update 只同步 outdated 的目標，不帶 `--force`；被改過的副本位元組不變。
- 一併修正 F74 留下的 Quick reply 問題，見 [F74](./F74-child-report-delivery.md) 的「後續」。

## 測試計畫

- **Unit**：doc_lint 每檔；主檔行數；連結存在、無孤立檔、參考檔無 frontmatter；所有原 F42 章節關鍵字仍存在；`print --file` 拒絕 `../` 與不存在的檔；`skill_notice` 的所有組合（outdated、modified、missing、混合、已 Later 同版本、Later 舊版本）；舊版雜湊接管後 `update` 寫入 `references/`。
- **GPUI headless**：預放 outdated 副本 → 橫幅出現；Update 後檔案更新、橫幅消失、modified 的副本位元組不變；Later 後重開不再顯示，版本提升後再顯示；只有 missing 時無橫幅。
- **TestSandbox（`crates/wells-cli/tests/skills_upgrade_cli.rs`）**：
  1. 沙盒 HOME 預放 0.2.0 單檔 `wells/SKILL.md` → `status` 為 outdated → `sync --only wells` 後為 up_to_date、`references/` 齊全、`print --all` 與磁碟內容一致。
  2. 預放手改過的 `wells/SKILL.md` → `sync` 跳過（結束碼 1）、`--force` 後備份存在。
  3. `wells update apply`（F50 測試用的本機 feed fixture）完成後輸出提示行且未寫入任何 skill 目錄。
- 不執行任何真實 agent CLI；不讀取使用者真實的家目錄。
