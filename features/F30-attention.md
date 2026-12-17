# F30 — 全域 Agent 導航與未讀狀態

- **Status**: `done`
- **Dependencies**: F29

## Definition of Done

- [x] 跨空間切換上一個及下一個 Agent，依狀態篩選含子代理
- [x] 已讀、背景完成、等待回覆和通知跳轉一致，重連不重複提醒
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## Implementation Summary

- **ADR Review**: Reviewed `ADR-0014`, `ADR-0015`, `ADR-0017`, `ADR-0019`, `ADR-0022`.
- **Unified Global Agent Roster, Status Filters & Unread State Machine (`crates/wells-app/src/attention.rs`)**:
  - `AttentionTracker` serves as the single source of truth for unread (`UnreadReason::NeedsReply` / `UnreadReason::BackgroundDone`) and reconnect-safe `AlertWatermark { state, status_updated_at_ms, exited_at_ms }` deduplication across sidebar badges, Space rollups, tab dots, Agents Panel, Prev/Next navigation, and notification jumps.
  - `collect_global_agents` deterministically traverses all Spaces -> Tabs -> Split Panes (emitting unpaned child subagents immediately after their parent) plus remaining unpaned/background sessions so zero agents or subagents are dropped.
  - `AgentStatusFilter` (`All`, `NeedsReply`, `Working`, `UnreadDone`, `SubagentsOnly`) never hides managed (`parent_session_id.is_some()`) or provider-native subagents.
  - `next_agent_in_roster`, `next_attention_agent`, and `resolve_agent_jump` power wrap-around cross-Space Prev/Next switching, oldest-first attention jumps, mounted pane focus, F29 Peek preview for background subagents/parked sessions, and workspace mounting.
- **Keymap & Action Registry (`crates/wells-app/src/keymap.rs`)**:
  - Added `ShortcutAction::NextAttentionAgent` (`agent.next_attention`, default `⌘⇧J`, `ActionContext::Global`) and updated `agent.next` (`⌘]`) / `agent.previous` (`⌘[`) to cross-Space navigation with zero default keymap conflicts and bare `⌘F` kept unbound.
- **Consistent Unread Badges & Reconnect Sync (`crates/wells-app/src/state.rs`, `crates/wells-app/src/ui.rs`, `crates/wells-app/src/ui/agents_panel.rs`, `crates/wells-app/src/ui/spaces.rs`, `crates/wells-app/src/ui/team_workspace.rs`, `crates/wells-app/src/ui/peek.rs`)**:
  - Extended `SpaceSummary` with `unread_count` and `unread_done_count` rolling up both mounted panes and unpaned child subagents.
  - Wired Space switcher badges, tab pills, sidebar team/member `"New"` indicators, top-bar Agents counter, Agents Panel filter pills + `← Prev`/`Next →` controls, `jump_to_session`, and `jump_from_notification` to `AttentionTracker` so focusing, peeking, quick-replying, or jumping clears unread consistently everywhere.
  - Preserved watermarks across `on_daemon_disconnected` so replaying an identical `SessionList` snapshot on reconnect emits zero duplicate desktop notifications and keeps already-read sessions read, while genuinely new transitions still alert once.

## Verification Results

- `cargo fmt --all -- --check`: passed
- `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets -- -D warnings`: passed (0 warnings)
- `RUSTFLAGS="-D warnings" cargo clippy -p wells-app --features gui-visual --all-targets -- -D warnings`: passed (0 warnings)
- `./scripts/gui-visual.sh headless`: passed (`22/22` `gui_regression` tests + `1/1` modal test, including 3 new F30 GPUI regression tests covering cross-Space Prev/Next + Peek subagent + consistent read clearing, Agents Panel filters including subagents + notification jump + `⌘⇧J`, and reconnect notification deduplication & read persistence; non-overlapping dialog controls verified at `1280x820` & `720x520`)
- `./scripts/verify.sh`: passed (`487` workspace unit tests including `160` in `wells-app` with 6 new `attention::tests::f30_*` + 1 new `agents_panel` subagent filter unit tests; `112` workspace integration tests including `20` in `wells-app/tests/app_daemon_sync.rs` with new F30 `TestSandbox` live-daemon OSC 7501 subagent unread & reconnect deduplication test; `0` `/tmp/w-*` leaks)
