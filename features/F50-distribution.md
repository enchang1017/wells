# F50 — 安裝、更新及回退

- **Status**: `pending`
- **Dependencies**: F34, F39

## Definition of Done

- [ ] 驗證 macOS 發行包、版本來源、CLI 與 daemon 配對，支援手動、通知及自動策略
- [ ] 驗證升級失敗回退、保留使用者設定、工作不中斷與隱私選項
- [ ] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。
