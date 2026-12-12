# F30 — 全域 Agent 導航與未讀狀態

- **Status**: `pending`
- **Dependencies**: F29

## Definition of Done

- [ ] 跨空間切換上一個及下一個 Agent，依狀態篩選含子代理
- [ ] 已讀、背景完成、等待回覆和通知跳轉一致，重連不重複提醒
- [ ] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。
