# F33 — 指令面板與快捷鍵

- **Status**: `done`
- **Dependencies**: F23, F24, F25, F26

## Definition of Done

- [x] 統一可列舉的動作、情境、參數、鍵位與說明，保留搜尋
- [x] 支援自訂鍵位、衝突提示、還原預設及無效設定回退
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## Verification Results

- **ADR Reviewed**: `docs/adr/ADR-0019-terminal-addresses-labels-and-action-keymap.md`
- **Unit Tests (`crates/wells-app/src/keymap.rs` & `team_workspace.rs`)**:
  - `ActionRegistry` completeness & uniqueness across all 62 `ShortcutAction` variants, zero default conflicts, bare `⌘F` unbound invariant.
  - `KeyChord` parsing, canonical config serialization, macOS badge formatting, invalid input rejection, `ActionContext` overlap rules (`Global` / `Workspace` / `Terminal` / `Overlay`).
  - Custom rebinding, unbinding, overlapping-context conflict detection (`detect_keymap_conflicts`), reset to defaults, and malformed/unsupported-version/partial-invalid `keymap.json` fallback without overwriting the file on disk.
  - Command Palette search matching ID, title, description, context, parameter hints, and live effective shortcut badges.
- **Tier 1 GPUI Regression Tests (`./scripts/gui-visual.sh headless` — 12/12 + 1/1 passed)**:
  - `gui_regression_f33_palette_registry_custom_keymap_conflicts_and_reset`: verifies Command Palette enumeration & live rebind badge updates, Settings -> Shortcuts layout at `1280x820` & `720x520`, chord recording & live dispatch, conflict banner rendering, and Reset Defaults persistence.
  - `gui_regression_f33_malformed_keymap_fallback_preserves_file_and_warns`: verifies malformed `keymap.json` boots cleanly on defaults, displays warning banners in Settings at `1280x820` & `720x520`, leaves broken file untouched on disk until explicit reset.
- **Integration Test (`TestSandbox`)**:
  - `f33_keymap_path_env_load_save_conflict_and_invalid_file_preservation` in `crates/wells-app/tests/app_daemon_sync.rs` (16/16 passed, zero `/tmp/w-*` leaks).
- **Static Analysis & Full Verification**:
  - `cargo fmt --all -- --check`: passed
  - `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets -- -D warnings`: passed (0 warnings)
  - `RUSTFLAGS="-D warnings" cargo clippy -p wells-app --features gui-visual --all-targets -- -D warnings`: passed (0 warnings)
  - `./scripts/verify.sh`: passed (401 workspace unit tests + 91 integration tests, zero `/tmp/w-*` leaks)
