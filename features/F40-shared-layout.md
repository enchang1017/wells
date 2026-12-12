# F40 — 多視窗共享版面

- **Status**: `pending`
- **Dependencies**: F27, F39

## Definition of Done

- [ ] 由同一來源保存機器空間、分頁和分割，焦點及縮放各自獨立
- [ ] 兩個客戶端並行更新、斷線重連及版本遷移不遺失工作
- [ ] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。
