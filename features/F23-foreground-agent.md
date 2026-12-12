# F23 — Shell 內的前景 Agent 辨識

- **Status**: `in_progress`
- **Dependencies**: F22
- **ADR**: ADR-0015

## Definition of Done

- [ ] 從受管 PTY 前景程序識別支援的 Agent，返回 Shell 即還原
- [ ] 保留原啟動與歷史資訊，不解析畫面或儲存參數
- [ ] 測試歧義、失效與真實 PTY 切換
