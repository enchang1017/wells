# ADR-0041: 本機更新、更新策略與回退（F50）

- **Status**: Accepted（預設值、網路同意規則與遠端 feed 由 [ADR-0046](./ADR-0046-official-releases-and-default-update-channel.md) 修訂）
- **Date**: 2026-12-20
- **Related Features**: `F50`（延伸 ADR-0027）

## Context

ADR-0027 規定預設手動安裝、背景網路請求需另行開啟、自動更新需驗證發行者，且安裝不得停止 daemon 或 session。F50 需要把這些規則落實成可執行的流程：`wells update` CLI、App 的 Settings 區塊與背景檢查，以及 `scripts/install-local.sh` 的本機重建安裝。

限制：

- macOS 上替換執行中的 `Wells.app` 必須以目錄搬移完成，不能逐檔覆寫。
- 沒有 Developer ID 時只能 ad hoc 簽章，無法證明發行者。
- 測試不能連外網，也不能動到使用者真正的 `/Applications` 或設定。

## Options Considered

1. **Sparkle 或其他第三方更新框架**：功能完整，但需要 Developer ID、EdDSA 金鑰與 appcast，會帶入 Objective-C 依賴，也無法安裝本機重建。
2. **daemon 負責更新**：可以集中排程，但會讓 daemon 擁有替換自身執行檔的權限，失敗時難以回退，也違反「安裝不碰 daemon」。
3. **CLI 與 App 共用 `wells-core::update`，以 `curl`、`ditto`、`codesign` 完成 I/O（採用）**：純決策表可做單元測試；I/O 都用系統工具，不新增 Rust 依賴；測試能以 PATH 上的假 `codesign` 和 loopback HTTP 伺服器驗證。

## Decision

- **純決策**：`wells_core::distribution::plan_update` 不做 I/O，輸出 `stay`、`notify_only`、`defer_while_busy`、`verify`、`apply`、`refuse(reason)`。背景觸發在 manual 模式一律 `stay`；背景只提供嚴格較新的 `X.Y.Z`；相同版本的不同 build 只有使用者明確要求（`--rebuild`）才安裝；automatic 模式需要已驗證的發行者（簽章 Team ID 與已安裝 App 相同）且沒有執行中的 session，否則只通知或延後。
- **設定**：`update.json` 存於 Wells 設定目錄，欄位為 `mode`（預設 `manual`）、`allow_network`（隱私開關，預設關閉）、`feed`、`cli_path`。Feed 只接受 `https://`、loopback 上的 `http://`，或不含 `..` 的絕對本機路徑；設定在寫入前先驗證。
- **Feed**：`wells-update.json` 清單（`version`、`build`、`archive`、`sha256`），由 `scripts/package-macos.sh` 與 `SHA256SUMS` 一起產生。本機 feed 只能指向同目錄的封存檔；遠端封存檔必須是 https。清單上限 64 KiB。下載使用 `curl --proto-redir =https`，並設定逾時與大小上限。
- **驗證**：比對 SHA-256，以 `ditto` 解壓到與 App 同目錄的 `.wells-update-*` 暫存區，再檢查 bundle id、`CFBundleShortVersionString`、內附 CLI 的 `--version` 與 `codesign --verify --deep --strict`。任一項失敗都會拒絕並移除暫存區，已安裝的 App 不變。
- **安裝與回退**：舊 App（以及 `cli_path` 指定的 CLI）先搬到 state 目錄的 `updates/previous/`，新 App 再以目錄搬移就位並重新驗證。任何一步失敗都會還原舊版本。`wells update rollback` 會對調目前版本與保留的版本。偏好設定、版面與 keymap 都不讀寫。
- **不中斷工作**：更新流程不送訊號、不停止 daemon、不結束 session。`wells update status` 會顯示 daemon 的 build 與 CLI 是否配對；切換到新的 daemon 仍需使用者自行執行 `wells server stop`。
- **入口**：`wells update status|policy|check|apply|auto|rollback`；App 在啟動 30 秒後執行一次背景檢查，之後每 6 小時一次（等同 `wells update auto`），並在 Settings 提供策略與操作，結果以頂部橫幅顯示。`scripts/install-local.sh` 改用 `wells update apply --package <bundle> --rebuild`，讓本機重建也保留回退副本。

## Consequences

- **Positive**：預設不連網；手動、通知、自動三種策略共用同一張決策表；本機重建與發行包走同一條驗證與回退路徑。
- **Trade-offs / Risks**：沒有 Developer ID 時，ad hoc 簽章的 App 只能手動安裝，automatic 模式只會通知。從沒有 App 的獨立 CLI 執行時，會以 CLI 本身的版本作為已安裝版本。`install-local.sh` 在首次安裝時仍直接複製。公證發行仍受 ADR-0027 的條件限制。
- **Verification**：`distribution_tests.rs` 與 `update::*` 的單元測試涵蓋決策表、版本比較、清單與 feed 驗證、簽章解析。`crates/wells-cli/tests/update_cli.rs` 使用 `TestSandbox`、`FakeApp`、假 `codesign` 和 loopback `FakeHttpServer`，驗證以下情境：安裝後保留設定並可回退；隱私開關關閉時不發出請求；notify 與 automatic 模式；有執行中 session 時延後安裝，且 daemon 存活並與 CLI 配對；錯誤的 checksum、壞掉的 bundle 與未簽章的 App 都不會改動任何檔案；CLI 替換失敗時還原；bundle 與 CLI 一起更新並一起回退。
