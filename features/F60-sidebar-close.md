# F60 — 關閉窗格同步側欄

- **Status**: `done`
- **Dependencies**: F54
- **ADR**: ADR-0013、ADR-0015

## Definition of Done

- [x] 關閉窗格與分頁時移除對應側欄列，保留仍開啟的分割與分頁
- [x] 背景 Session 留在 Agents 及快速前往，重新開啟後恢復側欄
- [x] 驗證刷新與重複引用，不終止 PTY
