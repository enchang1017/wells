# F50 — 安裝、更新及回退

- **Status**: `in_progress`
- **Dependencies**: F34, F39

## Definition of Done

- [ ] 驗證 macOS 發行包、版本來源、CLI 與 daemon 配對，支援手動、通知及自動策略
- [ ] 驗證升級失敗回退、保留使用者設定、工作不中斷與隱私選項
- [ ] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## Issue #1 首階段交付

- [x] 鎖定 Cargo.lock，從 workspace 版本產生 Apple Silicon App、CLI 與 SHA-256 清單。
- [x] 解壓後檢查簽章、架構、版本和 App 內附 CLI 的位元組一致性。
- [x] 提供免 Rust 的安裝、手動更新與回退說明，安裝流程不會停止 daemon。
- [ ] 使用有效 Developer ID 與公證設定驗收正式發行包。
- [ ] 完成通知、自動更新、故障回退及執行中工作的升級驗收。

預覽包使用臨時簽章。發行條件見 [ADR-0027](../docs/adr/ADR-0027-macos-distribution.md)。
