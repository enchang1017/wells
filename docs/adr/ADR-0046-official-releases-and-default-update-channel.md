# ADR-0046: 正式發行與預設更新頻道（修訂 ADR-0041）

- **Status**: Accepted
- **Date**: 2026-12-21
- **Related Features**: `F50`（修訂 ADR-0041，延伸 ADR-0027）

## Context

Wells 要推出第一個正式版本 v0.2.0（不是 preview）。使用者從 GitHub Releases 下載 DMG 安裝，App 應該在背景檢查新版本並通知，由使用者點擊安裝。專案沒有 Apple Developer ID，所以發行包仍是 ad hoc 簽章、未公證。

ADR-0041 的預設是 manual 模式、關閉網路、沒有 feed，所以下載安裝的使用者永遠不會知道有新版本。另外：

- `wells-update.json` 原本只寫封存檔名，只適合本機 feed。GitHub 的 `releases/latest/download/<file>` 會先轉址到 `releases/download/<tag>/<file>`，再轉到 `objects.githubusercontent.com` 等下載主機。
- 原本的網路開關同時擋住使用者自己按下的「檢查更新」，關閉時按鈕只會回報錯誤。
- 沒有 Team ID 時無法證明發行者，所以 automatic 模式不能自動安裝 ad hoc 版本。

## Options Considered

1. **維持 ADR-0041 的預設，在 README 教使用者手動開啟**：最保守，但大多數使用者不會去設定，也就收不到修正版。
2. **預設 automatic**：最省事，但 ad hoc 版本無法驗證發行者，背景替換 App 的風險太高，也違反 ADR-0027。
3. **預設 notify、允許背景網路檢查、使用官方 GitHub feed；只有使用者點擊才安裝（採用）**：使用者會收到新版本通知，安裝仍需本人同意，也維持 automatic 只裝已驗證發行者的規則。

## Decision

- **版本與發行物**：workspace 版本為 `0.2.0`。`scripts/package-macos.sh` 產生 `Wells-<v>-macos-arm64.dmg`（UDZO、磁碟名稱 `Wells`，內含 `Wells.app` 與指向 `/Applications` 的連結）、`Wells-<v>-macos-arm64.zip`、`wells-<v>-macos-arm64.tar.gz`、`SHA256SUMS`（涵蓋三個封存檔）與 `wells-update.json`。`scripts/test-macos-package.sh` 驗證 checksum，以 `hdiutil attach -nobrowse -readonly` 掛載 DMG，檢查 bundle id、版本、簽章與 `Applications` 連結，結束時一定卸載。
- **Feed 清單**：`WELLS_UPDATE_ARCHIVE_URL` 可把 `archive` 設為絕對 https URL，必須以 ZIP 檔名結尾；未設定時仍是同目錄的檔名，供本機 feed 使用。發行 workflow 設為 `https://github.com/<repo>/releases/download/v<v>/Wells-<v>-macos-arm64.zip`。從 https feed 讀到的清單，封存檔也必須是 https。
- **下載**：`curl --location --max-redirs 10 --proto =https,http --proto-redir =https`。第一個請求可以是 https 或 loopback http（feed 驗證已限制），之後的轉址只能走 https，GitHub 的兩次轉址都能通過。
- **預設設定**：`update.json` 不存在、或 `feed` 未設定時，使用常數 `DEFAULT_FEED` = `https://github.com/enchang1017/wells/releases/latest/download/wells-update.json`。使用者設定的 feed 優先。預設 `mode` 為 `notify`、`allow_network` 為 `true`，所以背景檢查會在啟動 30 秒後執行，之後每 6 小時一次，只顯示橫幅，不安裝。已存在且明確寫入 `manual` 或 `allow_network: false` 的設定檔維持原值。設定檔無法讀取時，App 退回 manual 且不連網。
- **同意規則**：`may_contact_network` 對 `Trigger::User`（CLI 的 `check`／`apply`、App 的「Check now」與橫幅的「Install update」）一律允許，因為點擊本身就是同意。背景檢查仍需要 `allow_network` 為真且模式不是 manual；不符合時回報 `stay`，不送出任何請求。`allow_network` 因此改稱「背景檢查」開關。
- **安裝**：手動安裝（使用者觸發）驗證 SHA-256、bundle id、`CFBundleShortVersionString`、內附 CLI 版本與 `codesign --verify --deep --strict`，不要求 Team ID，所以 ad hoc 正式版可以從橫幅或 Settings 安裝。automatic 模式仍要求已驗證的發行者，遇到 ad hoc 版本只通知。
- **App**：橫幅在有可安裝版本時顯示「Install update」按鈕；安裝失敗時橫幅改顯示原因。Settings › Updates 顯示實際使用的 feed（標示是否為預設）與背景檢查是否開啟。
- **發行 workflow**（`.github/workflows/release.yml`）：輸入 `version`（必填）與 `publish`（預設 false）。`package` job 建置、驗證並上傳五個檔案。`publish` job 確認該 SHA 在 main 有成功的 CI，tag `v<version>` 已存在就拒絕，執行 `shasum -c` 後以 `gh release create v<version> --target <sha> --latest`（非 prerelease，標題 `Wells v<version>`）先建草稿再發布。發行說明涵蓋內容、ad hoc 未公證、DMG 安裝、首次開啟（右鍵 › 打開或 `xattr -dr com.apple.quarantine /Applications/Wells.app`）、CLI 安裝、更新與 `wells update rollback`。最上層權限為 `contents: read`，只有 `publish` job 有 `contents: write`。

## Consequences

- **Positive**：下載 DMG 的使用者不必設定就能收到新版本通知；安裝仍要本人點擊，失敗可回退；同一份 `wells-update.json` 可以用在 GitHub、其他 https 主機或本機目錄。
- **Trade-offs / Risks**：預設會在背景連到 GitHub，只送出一般的 HTTPS 請求，不附帶使用者資料；可用 `wells update policy --network off` 或 manual 模式關閉。未公證的 App 首次開啟仍需使用者手動放行。`DEFAULT_FEED` 寫死官方 repo，fork 需自行設定 feed。取得 Developer ID 後應另立 ADR，改為簽章加公證，並讓 automatic 能驗證發行者。
- **Verification**：`distribution_tests.rs` 涵蓋同意規則與 ad hoc 手動安裝；`update::settings` 涵蓋預設值與明確設定優先；`update::manifest` 涵蓋 GitHub feed 的絕對與相對封存檔、https 不得降級；`update::tools` 涵蓋 curl 轉址參數；`update::flow` 驗證背景檢查關閉時不送請求。`update_cli.rs` 以 loopback `FakeHttpServer` 驗證：網路開關關閉時，使用者檢查與安裝 ad hoc 版本都會成功，背景檢查不送請求；未設定時 `policy` 顯示預設 feed。`ui::update_tests` 驗證橫幅按鈕安裝 ad hoc 版本，以及 Settings 的 feed 與背景檢查文字。`scripts/test-macos-package.sh --smoke` 在本機與 CI 實際產生並掛載 DMG。
