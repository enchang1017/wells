# F36 — 單一工作範本與首次訊息

- **Status**: `done`
- **Dependencies**: F35
- **ADR**: ADR-0020

## Definition of Done

- [x] 補齊現有 Team recipe 以外的個人與專案範本、列舉與預覽
- [x] 首次任務區分啟動參數與就緒後投遞，失敗可查且不重送
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## 驗收結果
- 已完成 [ADR-0020](../docs/adr/ADR-0020-single-task-templates-and-first-message.md)、`wells-core::templates`（Markdown frontmatter + JSON、Project 覆寫 Personal、`arg` / `stdin` 首次訊息投遞與不重送語意）與 `wells template {ls, show, run}` CLI。
- 透過 `./scripts/verify.sh` 全 6 關綠燈（含 `templates` 單元測試與 4 個 `TestSandbox` `templates_cli` 端對端測試：offline 列舉/預覽/覆寫、`arg` 啟動參數模式、`stdin` 就緒後單次投遞、超時/提早結束不重送與 JSON 失敗可查）。
