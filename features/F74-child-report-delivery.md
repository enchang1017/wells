# F74 — 子工作回報直達父工作：done 通知與分段送出

- **Status**: `done`
- **Dependencies**: F37（草稿保護與訊息投遞）、F38（父子工作監督）、F68（Wells Skill 位置）
- **ADR**: [ADR-0051](../docs/adr/ADR-0051-child-report-submission.md)

## 目標

lead 用 Wells 開 worker 時，worker 做完一輪就要讓 lead 知道，而且回報文字要真的送進 lead 的對話，不能停在輸入框當草稿。

## 範圍

- 子工作進入 `done` / `error` 時通知父工作（冪等鍵依轉換時間）。
- `wells supervise` 預設等待 `exited, blocked, done, error`。
- `send`（需要 Enter 時）、`deliver`、父工作通知改為：文字（必要時 bracketed paste）→ 等回顯 → 單獨 Enter → 檢查輸入列，必要時重按，上限內仍卡住就回報。
- Wells Skill 說明 lead 用 `--state blocked,done,error,exited` / supervise 預設，以及 done 會通知。

## Definition of Done
- [x] ADR-0051（Accepted）與 ADR 索引。
- [x] 單元測試：done/error 通知轉換與冪等鍵、supervise 預設、bracketed 包裝、回顯探針、重試與卡住回報、殘留文字不算草稿、VT 游標列與 bracketed 狀態。
- [x] 整合測試：假 agent（整串輸入視為貼上）收到 `wells send` / `wells deliver` 各送出一次、bracketed 模式送出、`/bin/sh` 只執行一次、子工作 `done` 後父工作收到 `[wells] child … done` 並送出。
- [x] Wells Skill 更新，doc lint 通過。
- [x] pre-commit（fmt、clippy、unit、integration）通過。

## 後續（F70 一併修正）
- Wells.app 的 Quick reply（底部輸入列、Needs You 橫幅回覆、建議選項）與 `wells reply` 走 `session.quick_reply`，原本把文字與 Enter 一次寫入 PTY，長回覆會被 Claude Code／Codex 當成貼上卡在輸入框。現在兩個字元以上的回覆改走 F74 的送出流程（文字 → 等回顯 → 單獨 Enter → 檢查並重按），單鍵回覆（如 `y`、`1`）與 `--no-enter` 維持原本一次寫入。單元測試 `session_quick_reply::tests`、整合測試 `quick_reply_submits_long_text_once_into_paste_detecting_agent`。
