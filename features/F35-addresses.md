# F35 — 終端位址與標籤

- **Status**: `done`
- **Dependencies**: F23, F24, F25, F26

## Definition of Done

- [x] 補齊短地址、名稱、機器限定地址、標籤增刪與查詢
- [x] 避免重用已終止目標，歧義不得自動送出，CLI JSON 與 GUI 一致
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## Verification

- **ADR Reviewed**: [ADR-0019](../docs/adr/ADR-0019-terminal-addresses-labels-and-action-keymap.md)
- **Protocol & Schema**: `SessionInfo` / `SessionRecord` backward-compatible `address` and `labels`, `SessionSpawnParams.labels`, `session.label` RPC (`METHOD_SESSION_LABEL`), OpenRPC 1.3.2 schema (`19` methods), `DaemonEvent::SessionMetaUpdated.labels` live sync to `SessionStore`, TUI, and GUI (`wells-app`).
- **Core Runtime**: Monotonic short address counter (`t1`, `t2`, ...) seeded from persisted `SessionStore::max_short_address` (never reused across exit, removal, or daemon restart), strict label key/value validation & AND filter matching, `TargetLookupPolicy::LiveOnly` / `PreferLive` / `HistoryNewest` target resolution rejecting exited targets on live-only operations and returning `AMBIGUOUS_TARGET` with candidate list on ambiguity.
- **CLI**: `wells run --label K=V`, `wells label <target> [--set K=V]... [--rm KEY]...` (plus positional `set`/`rm`), `wells ls --label K[=V]` + `ADDR` column, and seamless `t1` / `local:t1` / `<machine>:t1` routing across `send`, `read`, `wait`, `attach`, `kill`, `rm`, `reply`, `label`, `logs`, and `resume`.
- **Automated Verification (`./scripts/verify.sh`)**:
  - `bash -n` shell syntax check: pass
  - `cargo fmt --all -- --check`: pass
  - `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets -- -D warnings`: pass (0 warnings)
  - `cargo test --workspace --lib --bins`: pass (incl. new unit tests in `wells-protocol`, `wells-core`, `wells-cli`, `wells-app`)
  - `cargo test --workspace --test '*'`: pass (incl. `crates/wells-cli/tests/addresses_and_labels_cli.rs` with `TestSandbox`, verifying monotonic `t1`→`t2`→`t3`→restart→`t4`, label CRUD & filtering, `t2`/`local:t2` routing, exited target rejection, and ambiguous prefix zero-leak guarantee)
  - Leftover `/tmp/w-*` check: clean
