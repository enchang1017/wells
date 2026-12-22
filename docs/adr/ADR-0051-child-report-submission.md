# ADR-0051: 子工作回報直達父工作：done/error 通知與分段送出

- **Status**: Accepted
- **Date**: 2026-12-22
- **Related Features**: `F74`（修訂 ADR-0021 / F37、ADR-0022 / F38）

## Context

一個 Claude Code lead 透過 Wells 開 worker，worker 做完了 lead 卻一直沒收到。查出兩個根因：

1. **done 沒有通知。** claude、codex 等 agent CLI 做完一輪不會結束，狀態只變成 `done`。父工作通知只在子工作 exit 或 `Blocked` 時觸發；`wells supervise` 預設也只看 `[exited, blocked]`，所以等 agent worker 會等不到。
2. **送進 lead 的文字沒有送出。** `session.send` / `session.deliver` 把 `text` 與 `\r` 合成一次 PTY write。Claude Code、Codex 這類 TUI 會把一次收到的一串位元組當成貼上，`\r` 變成輸入框裡的換行而不是送出。使用者確認 worker 的回報文字停在 lead 的輸入框裡沒送出。

使用者決定：worker 的回報必須直接進到 lead 的對話，不能留成草稿。

## Options Considered

1. **只在文字後面多送一次 `\r`**：簡單，但仍是同一次或緊鄰的 write，TUI 照樣可能合併成貼上；對 shell 會多一行空提示。
2. **文字與 Enter 分兩次 write，中間等回顯，再檢查輸入列**（採用）：TUI 看到的是一段文字加上一個獨立按鍵；用畫面上的游標列判斷是否真的送出，必要時重按 Enter，上限內仍卡住就回報。
3. **改用各 agent 的私有 API / hook 注入訊息**：每家不同，且 Wells 的定位是終端層，不採用。

## Decision

- **通知**：子工作狀態「進入」`done` 或 `error`（前一狀態不同，或同狀態但訊息改變）時通知父工作，文字為 `[wells] child <label> done: <訊息摘要>`／`error: …`；冪等鍵為 `parent-notify:<done|error>:<child id>:<updated_at_ms>`，同一次轉換不會重送，下一輪做完會再通知。exit 與 needs_you 通知不變。
- **supervise 預設**：`DEFAULT_SUPERVISE_CONDITIONS` 改為 `[exited, blocked, done, error]`；協議文件、OpenRPC 與 CLI 說明同步更新。`done` 算完成，`error` 算失敗。
- **送出流程**（`crates/wells-core/src/submit.rs`，`send` 需要 Enter 時、`deliver`、父工作通知都走這裡）：
  1. 目標程式開了 bracketed paste（DECSET 2004，由 VT 畫面狀態得知）時以 `\x1b[200~…\x1b[201~` 包住文字，否則送原文；文字中的 `\x1b[201~` 會被移除。
  2. 至少等 80 ms，直到游標列出現文字尾端（回顯）或最多 250 ms，再單獨送 `\r`。
  3. 只有在看到回顯、且文字尾端至少 3 個字元時才驗證：500 ms 內游標列（含上一列以處理換行）不再出現文字尾端就算送出；否則再按 Enter，最多共 3 次。仍卡住時 `session.send` 回 `-32005`，`session.deliver` 回 `sent` 並在 `reason` 說明，daemon 記錄一行警告。
  4. 沒看到回顯（不回顯的程式、游標不在輸入列的 TUI）就只按一次 Enter，不重試，避免 shell 重複執行。
  5. 同一 session 的送出以 per-session 非同步鎖序列化，佇列 flusher 與立即送出不會交錯。
- `no_enter` 與純 `keys` 行為不變（不包 bracketed paste、不等待）。
- **草稿保護**：維持 F37 的判斷只依「人從 attach / GUI 打的字」與 quiet window；自動送出的殘留文字不算草稿。新增測試鎖住這點。

## Consequences

- **Positive**: lead 會在 worker 做完一輪時收到通知，且通知與 `wells send` 真的送出；`wells supervise` 預設就能等到 agent worker 完成。
- **Trade-offs / Risks**: 每次送出多 80–250 ms 延遲，驗證時最多再多約 1.5 秒。驗證依賴游標列，游標不在輸入框的 TUI 只能做到分段送出、無法確認。worker 做完再 exit 會收到 done 與 exit 兩則通知。`quick_reply` 仍是一次 write（回答選項通常是單鍵）。
- **Verification**: 單元測試涵蓋 done/error 通知轉換與冪等鍵、supervise 預設、bracketed 包裝、回顯探針、重試上限與卡住回報、殘留文字不算草稿；整合測試用會把整串輸入當貼上的假 agent 驗證 `wells send`、`wells deliver` 各只送出一次、bracketed 模式可送出、`/bin/sh` 只執行一次命令，以及子工作回報 `done` 後父工作收到並送出 `[wells] child … done`。
