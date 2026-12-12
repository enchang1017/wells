# F26 — GUI 互動與視覺回歸測試

- **Status**: `in_progress`
- **Dependencies**: F22
- **ADR**: ADR-0015

## Definition of Done

- [x] 驗證彈窗、鍵盤、滑鼠滾輪與焦點還原，隱藏 PTY 不得收到輸入
- [ ] 建立可重現的視覺基準及差異輸出
- [x] 提供本機及 CI 執行方式，明確區分原生與無頭測試

GPUI 事件測試已納入 CI。原生比較工具見 [GUI 測試說明](../docs/gui-testing.md)。目前執行環境無法啟動 AppKit 視窗，尚無經人工確認的原生基準圖。
