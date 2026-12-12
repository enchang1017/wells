# F23 — Shell 內的前景 Agent 辨識

- **Status**: `done`
- **Dependencies**: F22
- **ADR**: ADR-0015

## Definition of Done

- [x] 從受管 PTY 前景程序識別支援的 Agent，返回 Shell 即還原
- [x] 保留原啟動與歷史資訊，不解析畫面或儲存參數
- [x] 測試歧義、失效與真實 PTY 切換

驗收涵蓋受管 zsh 前景切換、同一程序群組內多代理歧義、版本號與非標準路徑。另以本機 Claude Code 2.1.345 的 --version 指令驗證 claude → shell。未讀取終端內文判定身分。
