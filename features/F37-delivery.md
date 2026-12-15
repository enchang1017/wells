# F37 — 草稿保護與訊息投遞

- **Status**: `done`
- **Dependencies**: F35

## Definition of Done

- [x] 使用者輸入中延後自動訊息，明確回報已送、排隊、逾時與取消
- [x] 阻塞不自動確認，測試並發注入、貼上、斷線與重複事件
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## Verification Results

- **ADR**: [ADR-0021](../docs/adr/ADR-0021-draft-protection-and-message-delivery.md)
- **Protocol & OpenRPC 1.3.2**:
  - 新增 `DeliveryStatus`（`sent` / `queued` / `timed_out` / `cancelled` / `blocked_refused` / `duplicate_ignored`）、`SessionDeliverParams`、`SessionDeliverResult`、`SessionDeliverCancelParams`、`SessionDeliverCancelResult`。
  - 註冊 `session.deliver` 與 `session.deliver_cancel` 至 `ALL_METHODS`（21 個 RPC 方法）與 OpenRPC 1.3.2 schema；零修改 `crates/wells-app/`。
- **Unit Tests**:
  - `wells-protocol`（26 passed）：`DeliveryStatus` 序列化、`session.deliver` / `session.deliver_cancel` NDJSON 往返與預設欄位、OpenRPC schema 驗證。
  - `wells-core`（184 passed，含 `delivery::tests` 6 個與 `session::tests` 3 個純記憶體測試）：`DraftActivity` 狀態機（打字、靜止窗口、`\r`/`\n`/`Ctrl-C`/`Ctrl-D`/`Ctrl-U` 清除、UTF-8／編輯鍵、焦點事件忽略、1-byte 拆塊 bracketed paste `\x1b[200~`…`\x1b[201~`、斷線防卡死）、有界 `IdempotencyCache`、`Blocked` 立即與佇列中拒絕、FIFO 並發排隊、逾時零洩漏、非阻塞 `queued`、顯式取消與 session 結束取消。
  - `wells-cli`（57 passed）：`wells deliver` / `wells deliver-cancel` 參數解析與退出碼對應（`sent`/`queued`/`duplicate_ignored` -> 0、`timed_out` -> 124、`blocked_refused`/`cancelled` -> 1）。
- **Integration Tests (`TestSandbox`)**:
  - `crates/wells-cli/tests/delivery_cli.rs`（4 passed，1.67s，零孤兒行程與零殘留目錄）：
    1. `deliver_defers_while_user_typing_and_flushes_on_submit` — 使用者輸入部分草稿期間 `wells deliver` 延後且不洩漏位元組，按 `Ctrl-U` 後立即 flush 並回報 `status: "sent"`。
    2. `deliver_times_out_while_bracketed_paste_open_and_recovers_on_disconnect` — 未閉合 bracketed paste 期間逾時回傳 exit code `124`、`status: "timed_out"`、`bytes_written: 0`；最後一位 attach client 斷線後自動清除卡住的 paste 狀態並成功投遞。
    3. `deliver_refuses_blocked_session_without_auto_confirm` — `needs_you`（`blocked`）session 拒絕自動訊息（`status: "blocked_refused"`, `bytes_written: 0`），session 維持 `blocked`；改用顯式 `wells reply` 仍正常解除阻塞。
    4. `deliver_concurrent_queue_idempotency_and_cancel_with_zero_leaks` — 非阻塞排隊（`--timeout-ms 0`）、重複 `--idempotency-key`（佇列中與已送後皆回報 `duplicate_ignored`）、指定 `delivery_id` 取消、剩餘訊息嚴格依 FIFO 順序送達並通過 `assert_no_leaks()`。
  - `crates/wells-cli/tests/schema_cli.rs`（3 passed）。
- **Full Gate**: `./scripts/verify.sh`（shell syntax、`cargo fmt`、`cargo clippy --workspace --all-targets -- -D warnings`、workspace unit tests、workspace integration tests、`/tmp/w-*` 殘留檢查）全數通過，0 warning。
