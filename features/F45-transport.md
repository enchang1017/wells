# F45 — 標準輸入輸出傳輸與非互動命令

- **Status**: `pending`
- **Dependencies**: F43

## Definition of Done

- [ ] 支援受信任的連線命令及無 PTY 執行，保留輸入、輸出、錯誤與退出碼
- [ ] 驗證大流量、取消、版本不合與連線中斷
- [ ] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。
