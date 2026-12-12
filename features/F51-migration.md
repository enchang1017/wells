# F51 — Herdr 遷移與替代驗收

- **Status**: `pending`
- **Dependencies**: F30, F36, F42, F44, F46, F49, F50, F55, F57, F58, F59

## Definition of Done

- [ ] 唯讀盤點可移轉的空間、範本、快捷鍵及設定，預覽差異與不支援項
- [ ] 以實際工作流演練並保留結果，原始環境不變，可回退，不宣稱移轉活體 PTY
- [ ] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。
