# F26 — GUI 互動與視覺回歸測試

- **Status**: `done`
- **Dependencies**: F22
- **ADR**: ADR-0015

## Definition of Done

- [x] 驗證彈窗、鍵盤、滑鼠滾輪與焦點還原，隱藏 PTY 不得收到輸入
- [x] 建立可重現的視覺基準及差異輸出
- [x] 提供本機及 CI 執行方式，明確區分原生與無頭測試

GPUI 事件測試已納入 CI。原生比較工具見 [GUI 測試說明](../docs/gui-testing.md)。已於 2026-12-14 在原生 macOS Metal 環境建立基準圖 `crates/wells-app/tests/gui-baselines/workspace-empty.png` 並通過 `./scripts/gui-visual.sh native`（0/1049600 pixels over tolerance）與 `./scripts/gui-visual.sh e2e`（7/7 步驟通過）。
