# F46 — 跨機器檔案工作流

- **Status**: `pending`
- **Dependencies**: F45, F32

## Definition of Done

- [ ] 對指定機器讀取、傳送、寫入及精準替換，支援貼上附件
- [ ] 覆寫有預覽，來源已變更或路徑不明時中止，失敗不留半份檔案
- [ ] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。
