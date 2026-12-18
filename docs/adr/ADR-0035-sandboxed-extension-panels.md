# ADR-0035: 擴充面板：內容雜湊批准、`sandbox-exec` 分項權限與受監督子程序（F48）

- **Status**: Accepted
- **Date**: 2026-12-19
- **Related Features**: `F48`（建立在 `F47`／ADR-0034 版面停駐區、`F33`／ADR-0019 動作註冊表、`F41`／ADR-0031 桌面控制端點之上；為 `F49`、`F57`、`F58` 的基礎）

## Context
F47 已讓面板以字串 id 放進具名停駐區，並允許 `ext:<name>` 命名空間與執行期註冊。F48 要讓第三方程式碼提供面板內容與動作，同時：

- 網路、檔案與程序（產生子程序）三種能力要分開授權，另有可讀取的 Wells 狀態範圍。
- 未批准的程式碼絕對不能執行；程式碼或權限改變後要重新批准；撤銷要立即停止。
- 擴充崩潰、卡住、大量輸出或送出錯誤訊息時不能拖垮 UI 或其他擴充。
- 熱載入，並相容舊版 manifest。
- 提供列出、檢查、批准、撤銷與查看紀錄的工具。

審查既有決策後的限制：

1. ADR-0034：面板以 `LayoutProfiles::register_panel` 註冊、未知面板 id 在版面檔中保留；版面檔每秒輪詢、無效時保留上一版。擴充面板直接沿用，不改版面檔格式。
2. ADR-0019／ADR-0031：所有可執行動作都在 `ActionRegistry`，Command Palette 與 `wells desktop run` 共用；不為每個擴充動作新增登錄項。
3. ADR-0030：版面與可見度屬於本機狀態，擴充執行狀態也只存在本機 App 程序，不進 daemon 共享文件。
4. ADR-0031 第 1 點：daemon 與 desktop socket 都在使用者私有目錄並以 uid 檢查保護；若擴充能連 Unix socket，等同取得終端控制權。
5. macOS 沒有可由一般 App 動態套用到子程序、又不需簽章 entitlement 的公開沙盒 API；`sandbox-exec`（Seatbelt SBPL）仍隨系統提供，雖標示為 deprecated，但是目前唯一能在不簽章的前提下做到核心層級拒絕的方式。

## Options Considered
1. **在 App 程序內載入（動態函式庫／WASM／JS 引擎）**：渲染最直接，但動態函式庫無法隔離；WASM／JS 需要內嵌執行環境並自行實作檔案與網路代理，成本高且仍與 UI 同程序，崩潰或無限迴圈會影響 UI。
2. **每個擴充一個子程序，以 stdin/stdout NDJSON 溝通，`sandbox-exec` 依授權產生 SBPL 設定檔**：語言不限；核心層級強制網路／檔案／程序限制；崩潰與卡住只影響該子程序；需要 `/usr/bin/sandbox-exec` 存在。
3. **子程序但不加沙盒，只靠 manifest 宣告**：最簡單，但宣告無法強制，「分開授權」只是名義上的。

## Decision
採用選項 2，核心邏輯放在 `wells-core::extensions`（CLI 與 App 共用），App 只負責繪製與面板註冊。

1. **安裝位置與 manifest（`manifest.rs`、`paths.rs`）**：每個擴充是 `~/.config/wells/extensions/<name>/` 下的資料夾（`WELLS_EXTENSIONS_DIR` 可覆寫，與 `WELLS_LAYOUTS_DIR` 一致），含 `manifest.json`（上限 64 KiB）。目前版本 `manifest_version: 2`：`{name, version, description?, entry: {path, args?}, panels: [{id, title, docks?, actions?}], actions: [{id, title}], permissions: {network, files: {read, write}, process, state}}`。所有層級 `deny_unknown_fields`——未知的權限鍵一律視為錯誤，避免使用者以為某項限制存在。名稱 1–32 字小寫英數與 `-_`，必須等於資料夾名；面板 id ≤24、動作 id ≤32；`entry.path` 必須是資料夾內的相對路徑（不可 `..`、不可絕對）；檔案授權路徑必須是絕對路徑或 `~/` 開頭，不可含 `..`、引號、反斜線或控制字元，且不可是 `/`；`state` 只接受 `sessions.read`、`layout.read`。
2. **舊版相容**：`manifest_version: 1`（`{name, version, command, args?, panel: {title}}`）在載入時轉換為 v2：單一面板 `main`（右／左停駐區）、沒有動作、沒有任何權限。`manifest_version` 缺少或為 0 是錯誤；大於 2 時提示「由較新的 Wells 寫入，請更新」。`Manifest.source_version` 保留原始版本供檢查工具顯示。
3. **內容雜湊與批准（`tree.rs`、`approvals.rs`）**：雜湊涵蓋擴充資料夾內**所有**一般檔案（依相對路徑排序，包含路徑、可執行位元、長度與內容；上限 512 檔、16 MiB、8 層），遇到符號連結或特殊檔案即拒絕載入——只雜湊 manifest 與 entry 會讓 entry `source` 進來的其他檔案逃過批准。批准紀錄存放在 Wells 狀態目錄（`<state>/extensions/approvals.json`，`0600`、原子寫入），不在擴充資料夾內；紀錄釘選 `hash`、要求的權限 `requested` 與實際授予的 `granted`。判定（`evaluate_approval`）：沒有紀錄→未批准；雜湊不同→需重新批准；要求的權限改變→需重新批准；`granted` 超出 `requested`（紀錄遭竄改）→需重新批准；批准檔損毀或版本不符→全部視為未批准（fail closed）。
4. **分項授權**：`granted ⊆ requested`。`wells ext approve <name> --without network|files|process|state` 可逐項保留不授予；App 設定頁的「Approve & run」授予全部要求的權限，按鈕上方列出每一項。
5. **啟動前驗證快照（`launch.rs`）**：每次（重新）啟動都重新執行：確認 `sandbox-exec` 存在且可執行→把來源資料夾複製到 `<state>/extensions/<name>/run/`（檔案設為唯讀）→重新解析快照內的 manifest、重新計算快照雜湊→重新讀取批准檔並比對→只執行快照。如此來源資料夾在檢查與執行之間被修改（TOCTOU）也不會執行未批准的內容。任何一步失敗都不啟動，狀態為 `failed` 並記錄原因，不重試（重試不會改變結果）。
6. **沙盒設定檔（`sandbox.rs`）**：以 `sandbox-exec -p <profile> <entry> <args…>` 啟動，`env_clear` 後只給 `PATH=/usr/bin:/bin`、`HOME`／`TMPDIR`（指向私有資料夾）、`LANG`、`WELLS_EXTENSION`、`WELLS_EXTENSION_DATA`；工作目錄為私有資料夾；子程序自成 process group。SBPL 為 `(deny default)` 加上：
   - 基本：`file-read-metadata`、讀 `/` 本身、讀系統函式庫與執行檔（`/System`、`/usr/lib`、`/usr/share`、`/bin`、`/usr/bin`、dyld 快取、`/Library/Apple`）、`/dev/null|zero|random|urandom`、`sysctl-read`、對自己送訊號。
   - 擴充快照唯讀；`<state>/extensions/<name>/data/` 可讀寫。
   - 未授予 `process`：不允許 `process-fork`；`process-exec` 只允許 entry、shebang 直譯器與系統 shell（`/bin/sh` 會轉呼叫 `/bin/bash`）。授予後允許 fork 與任意 exec，但子程序繼承同一個沙盒，網路與檔案限制不變。
   - 授予 `network`：只允許 IP socket（`network-outbound (remote ip)`、`network-bind/inbound (local ip)`、`system-socket`）、DNS 用的 `com.apple.dnssd.service` 與 `/etc/hosts`、`resolv.conf`。刻意不使用 `(allow network*)`，因為那會包含 Unix socket，可連到 Wells daemon 或 desktop socket（ADR-0031）。
   - `files.read` → `file-read*`；`files.write` → `file-read*`＋`file-write*`。`~` 展開為使用者家目錄，路徑先 `canonicalize`（`/tmp` → `/private/tmp`），不存在的尾段保留。
   - 字串以 SBPL 規則跳脫 `"` 與 `\`（manifest 驗證已先拒絕這兩個字元，雙重保護）。
   - `sandbox-exec` 路徑不可由環境變數覆寫（否則可被換成不設限的程式）；只有 `HostConfig` 可在測試中指定，以驗證不存在時 fail closed。
7. **協定（`messages.rs`）**：每行一個 JSON 物件。擴充→App：`panel {panel, title?, message?, items: [{id, label, detail?, status?}]}`（`status` 為 ok／warn／error／busy／idle）、`heartbeat`、`pong {seq}`、`log {level?, message}`。App→擴充：`hello {protocol: 1, extension, granted}`、`invoke {action, panel?, item?}`、`state {scope, data}`（只送已授予的範圍，內容未變不重送）、`ping {seq}`、`shutdown`。驗證：單行 64 KiB、項目 ≤100、標籤 ≤200、說明 ≤500、不可含控制字元（防 ANSI 注入）、只能更新 manifest 宣告的面板、未知型別或欄位拒絕。
8. **故障隔離（`process.rs`、`supervisor.rs`）**：每個擴充一條監督執行緒，另有 stdout 讀取、stdin 寫入、stderr 紀錄三條執行緒；UI 執行緒只讀取快照，不直接做 I/O。
   - 讀取端逐塊讀取、超過 64 KiB 的行整行丟棄（不會先配置整行）；佇列滿時丟棄並計數；token bucket（容量 40、每秒 20）限制訊息速率；所有丟棄（格式錯誤、過大、未宣告面板、超速、佇列滿）計入 `dropped_messages`，最近 10 筆錯誤保留；單次執行丟棄超過 500 筆視為洪水而停止。
   - 每 5 秒送 `ping`，15 秒內沒有任何訊息視為卡住並停止。
   - stderr 與 `log` 訊息寫入 `<state>/extensions/<name>/extension.log`，每次執行上限 256 KiB，超過 1 MiB 時輪替為 `.log.1`。
   - 非要求的結束（包含結束碼 0）都算失敗：退避 0.5 s × 2ⁿ（上限 30 s）後重啟，連續 3 次後停在 `failed`；執行超過 60 秒視為穩定並重設計數。`failed` 只有在重新批准、程式變更或明確 Restart 後才會再啟動。
   - 停止時送 `shutdown`，1 秒寬限後對整個 process group 送 `SIGKILL`。一個擴充失敗不影響其他擴充的執行緒或程序。
9. **熱載入與對帳（`catalog.rs`、`host.rs`）**：App 每 500 ms 在背景執行緒呼叫 `ExtensionHost::reconcile`：以檔案大小／修改時間／權限的指紋判斷是否需要重新雜湊，重新讀取批准檔，然後計算「應執行」集合（批准且雜湊相符，以 `hash + approved_at` 為鍵）；執行中但不在集合內→停止；在集合內但未執行→啟動。因此：程式碼或 manifest 改變→停止並顯示「需重新批准」；manifest 變成無效→停止並顯示錯誤（**不**保留上一版繼續執行——與 ADR-0034 的版面不同，因為版面只是資料，而擴充是程式碼，保留舊版執行等同在使用者以為已更新時仍跑舊程式）；資料夾被刪除→停止；CLI 撤銷或在另一個 App 視窗撤銷→最多 500 ms 內停止。App 內的撤銷會立即停止。每次狀態改變寫入 `<state>/extensions/<name>/status.json`（含 App pid），供 CLI 檢查。
10. **面板與動作（`wells-app::extension_panels`、`ui/extensions_ui.rs`）**：manifest 有效的擴充（無論是否批准）以 `ext:<name>.<panel>` 註冊到 `LayoutProfiles`（新增 `unregister_panel`，內建面板不可移除），允許的停駐區來自 manifest；manifest 改變時更新或移除。使用者以 `layout.toggle_panel panel=ext:<name>.<panel> dock=…` 放進停駐區。繪製：左右停駐區開啟（`sidebar_visible`／`inspector_open`）或底部停駐區可見時，於該停駐區內建面板旁繪製一欄擴充面板（標題列含狀態點、錯誤列、訊息、項目與動作按鈕）。未批准、需重新批准或無效的擴充不繪製任何內容（撤銷即移除面板）；`failed`／重啟中顯示錯誤。按鈕只在 `running` 時可按。新增 `ActionRegistry` 動作 `extension.invoke {extension, action, panel?}`（Workspace 情境，無快捷鍵），讓 `wells desktop run` 與 Palette 共用；Palette 無參數執行時開啟設定。`wells desktop diagnose` 新增來源 `extensions`（無效、失敗、需重新批准）。
11. **狀態範圍**：`sessions.read` 為 `[{id, address, name, status}]`；`layout.read` 為作用中版面名稱與各停駐區的可見度和面板清單。每次對帳時由 App 產生，只送給授予該範圍且正在執行的擴充。
12. **檢查工具（`wells-cli::extensions`）**：`wells ext list|inspect <name>|approve <name>|revoke <name>|logs <name>`，除 `logs` 外都支援 `--json`（錯誤時輸出 `{"error": {message, code}}`）。`inspect` 顯示 manifest（含來源版本）、`ext:` 面板 id、要求與授予的權限、雜湊、狀態、執行期計數與最近錯誤（只有在 App 程序仍存活且雜湊相同時才採用 `status.json` 的執行期資料）。`approve` 一定要明確確認：互動終端詢問 `[y/N]`；非互動或 `--json` 必須帶 `--yes`，否則以結束碼 `2` 拒絕；`--expect-hash <prefix>` 可確保批准的正是剛檢查過的內容。設定 › Workspace 新增 Extensions 區塊：每個擴充的狀態、原因、權限清單與 Approve & run／Revoke／Restart。

### 威脅模型
- **防護對象**：使用者安裝但尚未完全信任的擴充程式碼，以及事後被修改（包含被其他工具或供應鏈更新替換）的擴充資料夾。
- **保證**：未經使用者明確批准的內容不會執行；批准後的任何檔案變更都需要重新批准；擴充只能使用被授予的網路（僅 IP）、檔案路徑與子程序能力，由核心沙盒強制；擴充不能連到 Wells daemon 或 desktop 控制 socket；不能讀寫批准檔或其他擴充的資料；不當行為（崩潰、卡住、洪水、畸形或過大訊息、ANSI 控制字元）只影響該擴充本身。
- **不在防護範圍**：
  - 以同一使用者身分執行的其他程式：它們本來就能修改 `approvals.json`、Wells 設定或直接執行程式；Wells 不是對抗本機惡意程式的邊界。
  - 已授予的能力被濫用：授予 `network` 後可把已授予範圍內讀到的資料外傳；授予 `files.write` 的路徑可被任意修改；授予 `process` 後可執行任何系統可讀的執行檔（仍在沙盒內）。
  - `file-read-metadata` 全域允許：擴充可得知任意路徑是否存在、大小與時間，但不能讀內容。系統函式庫與 `/usr/bin` 可讀。
  - 資源耗盡：CPU、記憶體、磁碟（私有資料夾）沒有配額；過度消耗只能由使用者撤銷。
  - 時序或旁路通道、核心或 `sandbox-exec` 本身的漏洞；Apple 未來移除 `sandbox-exec` 時擴充將無法執行（fail closed，不會降級為無沙盒）。
  - 面板內容的真實性：擴充可以顯示任何文字（已移除控制字元），使用者不應把擴充面板當成 Wells 本身的訊息。
  - 多個程序同時寫 `approvals.json`（CLI 與 App）為「最後寫入者勝出」；不會產生半寫入檔案，但同時批准兩個擴充可能遺失其中一筆，需要重新批准（fail closed）。

## Consequences
- **Positive**：擴充可用任何語言撰寫（只需讀寫 stdin/stdout），權限由核心強制；CLI、App 設定與 `wells desktop run` 共用同一套批准、對帳與動作；F49 的內建面板與 F57／F58 可以沿用 `ext:` 以外的同一條面板註冊與停駐區繪製路徑。
- **Trade-offs / Risks**：
  - 依賴標示為 deprecated 的 `sandbox-exec`；以 fail closed 處理消失的情況，並以 TestSandbox 測試在每次 CI 驗證實際拒絕行為。
  - 沒有 `process` 權限時，`/bin/sh` 腳本不能使用任何外部指令（`fork` 被拒時 bash 會直接結束），只能用內建指令；需要 `jq`、`git` 等工具的擴充必須申請 `process`。
  - 每次啟動都複製整個擴充資料夾（上限 16 MiB）；換取不受 TOCTOU 影響。
  - 擴充面板與內建面板在同一停駐區時是並排的另一欄，而非同欄堆疊；F49 可在統一堆疊時調整。
  - App 設定頁的批准一次授予全部要求的權限；逐項保留目前只在 CLI（`--without`）提供。
  - `wells desktop state` 未包含擴充面板內容；以 `wells ext inspect --json` 取得。
- **Verification**：
  - Unit tests（`wells-core::extensions::tests`，23 項）：v2 預設值、v1 轉換、較新／缺少／0 版本與大小上限、結構／權限／面板與動作錯誤；權限逐項保留與子集合判定；雜湊與權限釘選、擴大權限與竄改紀錄；批准檔往返、`0600`、撤銷、損毀與未知版本 fail closed；雜湊涵蓋新增檔案與可執行位元、拒絕符號連結；唯讀快照與 shebang；目錄掃描快取、錯誤名稱、刪除 entry；四種權限組合的 SBPL、未授予時不含網路／fork 規則、網路不含 Unix socket、字串跳脫、路徑展開與 `/private/tmp`、缺少 `sandbox-exec`；訊息驗證（9 種拒絕）與單行編碼；速率限制；退避倍增與上限；讀取端丟棄過大行與佇列滿計數；狀態推導；資料夾解析。`wells-app::extension_panels::tests`（3 項）：面板 id 往返、註冊／移動／移除、狀態快照。
  - `TestSandbox` 跨程序（`wells-cli/tests/extensions_cli.rs` 10 項、`extensions_sandbox.rs` 7 項），全部以真實 `sandbox-exec` 子程序與 `wells` binary 執行：未批准從不執行（標記檔不存在）且 CLI 需 `--yes`、雜湊前綴不符拒絕；批准後面板內容、動作往返、`inspect --json`／文字、`logs`；撤銷（CLI 與 App）後程序結束、面板內容消失、重新批准可再執行；修改 entry、新增檔案、擴大權限都需重新批准且新程式碼從未執行；v1 manifest 執行與較新版本被拒；缺少 `sandbox-exec` fail closed；無效擴充列出與拒絕批准、`--without network`、JSON 錯誤格式；狀態範圍只送給已授予者；範例擴充可執行；只授予 `process` 時 TCP（本機 listener）、Unix socket、未授予檔案的讀寫皆被拒；授予網路與檔案後只開放授予部分且 Unix socket 仍被拒；`--without network` 實際生效；沒有 `process` 時子程序無法啟動；崩潰達到重啟上限而另一個擴充 pid 不變、Restart 可重試；卡住與洪水被停止；畸形、未宣告面板與過大訊息被丟棄且計數為 3。
  - GPUI headless（`wells-app/src/ui/extension_tests.rs`，2 項）：已批准擴充以 `layout.toggle_panel` 放進底部停駐區後繪製面板與項目，點擊動作按鈕後擴充回應更新、`extension.invoke` 經桌面控制執行與錯誤碼；設定頁 Approve 前不繪製也不建立快照，Approve 後執行，Revoke 後面板移除且程序結束。
