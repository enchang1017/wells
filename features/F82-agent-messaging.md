# F82 — Agent 之間的訊息：信封、草稿等待、長訊息轉檔與首則訊息追蹤

- **Status**: `done`
- **Dependencies**: F37（草稿保護與送出佇列）、F74（子工作回報直達父工作）
- **ADR**: [ADR-0059](../docs/adr/ADR-0059-agent-message-envelope-and-draft-hold.md)

## 目標

讓 agent 之間的訊息像 herdr-core 一樣可靠且看得懂：收件者知道是誰傳的、怎麼回覆；人的草稿不被插話；
長訊息轉成檔案；首則任務是否送達可查。

## 範圍

- `<wells from=… reply=…>` 信封：agent 呼叫的 `wells send`、`wells team msg`／`broadcast`、父工作通知、
  agent 啟動的 `stdin` 首則任務；`--raw` 關閉。
- `<state_dir>/config.toml` 的 `draft_wait_secs`（預設 60），每次送出時讀取。
- 超過 2000 字元或 40 行的內容寫入 `<state_dir>/messages/<to>/`，信封只帶摘要與路徑；自動清理。
- 首則訊息 `pending` 狀態、`first_message` JSON 欄位、`wells get`、App Inspector 警示。
- 更新內建 `wells` skill 與團隊參考檔。
- Workflow lead 收尾時以 `wells rm --force` 關閉 worker；App 收到 `SessionRemoved` 時關閉該 session 的 pane／分頁（最後一個或釘選分頁保留空 pane），Exited 不受影響。
- 不含：`wells wait`／`supervise` 收到訊息時喚醒（列為後續）。

## Definition of Done

- [x] 單元測試：`message::tests`（信封組裝與屬性順序、引號／反斜線／控制字元跳脫、`</wells>` 改寫、轉檔門檻與摘要、路徑元件、檔案 0600／目錄 0700 與不重複、清理、`draft_wait_secs` 解析與每次讀取、等待視窗與逾時計算）；`first_message::tests`（狀態推導、`pending` 在 session 結束後視為失敗、JSON 形狀）；`supervision` 父工作通知信封；`session` 父工作通知草稿保護；`wells-cli` 的 `messaging`、`session_view` 單元測試。
- [x] 整合測試：`wells-cli/tests/agent_messaging_cli.rs`（agent→agent `wells send` 帶 from／reply 且 `</wells>` 被改寫；人送與 `--raw` 不包裝；長訊息落檔 0600 並只送出摘要與路徑；`draft_wait_secs = 2` 時 `wells deliver` 等待約 2 s；template 首則訊息逾時在 `wells ls --json` 與 daemon 重啟後的 `wells get --json` 都顯示）；更新 `submit_delivery_cli`、`supervision_cli`、`team_and_history_cli` 的新格式。
- [x] pre-commit（fmt、clippy、unit、integration）通過。

## 已知限制

- `wells wait`／`wells supervise` 收到訊息時不會以 `reason: message` 喚醒（後續 feature）。
- 遠端路由（`<machine>:<target>`）時 `reply` 不含機器前綴。
- 長訊息檔是明文（0600），只依數量與 7 天清理。
- 父工作通知與團隊訊息格式改變，依賴舊 `[wells] child …`／`[WELLS TEAM:…]` 字串的腳本需更新。
