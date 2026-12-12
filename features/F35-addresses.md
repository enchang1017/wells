# F35 — 終端位址與標籤

- **Status**: `pending`
- **Dependencies**: F23, F24, F25, F26

## Definition of Done

- [ ] 補齊短地址、名稱、機器限定地址、標籤增刪與查詢
- [ ] 避免重用已終止目標，歧義不得自動送出，CLI JSON 與 GUI 一致
- [ ] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。
