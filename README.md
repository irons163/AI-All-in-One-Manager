# aiom — AI All-in-One Manager

用 Rust 寫的 AI 程式助理 CLI 帳號管理工具。一個指令管理 **Claude Code、Codex、Antigravity、Grok（CLI、Grok Bot、Grok Build）、OpenCode**（以及任何你自行定義的工具）的多個帳號，並在它們之間切換。

各家 CLI 一次只能登入一個帳號。`aiom` 把「目前的登入狀態」存成具名帳號，之後可以隨時換回來，不必重新走一次瀏覽器登入流程。

有兩種使用方式，共用同一份核心與同一份帳號資料：

- **AIOM.app**：macOS 桌面 App（Rust + Tauri），用視窗管理與切換帳號。
- **`aiom`**：命令列工具，適合寫進腳本或在終端機快速切換。

## 使用前請先了解

- **非官方工具**：AIOM 與 Anthropic、OpenAI、Google、xAI、Cursor 等公司沒有任何關係，也沒有經過它們認可。
- **依賴未公開的格式與 API**：各工具存放登入的方式，以及查詢額度用的服務，都不是公開文件化的介面。對方一改，相關功能就可能失效，請以各服務自己的畫面為準。
- **使用規範由你自行負責**：AIOM 只在你自己的電腦上，替你保存與切換**你自己的**帳號登入。在多個帳號之間切換是否符合各服務的使用條款，請自行確認。
- **資料只留在本機**：除了向各服務自己的伺服器查詢額度之外，AIOM 不會把任何資料送到別處（見「運作方式與安全性」）。
- **支援平台**：桌面 App 只支援 macOS。命令列工具以 macOS 為主；程式在其他系統會改用各 CLI 的檔案型憑證，但沒有在 Linux、Windows 上測試過。

## 桌面 App

目前請從原始碼建置。建置出來的 App 只有本機的臨時簽章（ad-hoc），在自己的電腦上可以直接執行；它還沒有 Apple 開發者簽章與公證，所以若把建置好的 App 傳到別台 Mac，macOS 的 Gatekeeper 會擋下來。

需要 Rust 工具鏈（<https://rustup.rs>）與 Xcode Command Line Tools。

```bash
scripts/bundle-macos.sh
```

會產生 `dist/AIOM.app`，雙擊即可開啟。加上 `--install` 會另外複製一份到 `/Applications`：

```bash
scripts/bundle-macos.sh --install
```

App 的畫面：

- 左側列出所有 provider，圓點顯示狀態（綠：登入與使用中帳號一致；黃：已登入但尚未儲存，或登入的身分與使用中帳號不同）。
- 右側顯示目前登入的身分、已儲存的帳號清單，以及每個帳號的「切換／改名／刪除」。
- **自動儲存**：App 一看到還沒存過的登入就會自動存成帳號，名稱取自信箱 `@` 前面的部分（撞名時用完整信箱，再不行就加編號）。在終端機直接用 CLI 登入別的帳號，回到 App 也會自動多出一個帳號；登入的若是已存過的帳號，則直接設為使用中，不會重複建立。
- **儲存目前登入…**：用自訂的名稱與備註另存目前的登入。
- **登入新帳號…**：開啟終端機視窗執行該 CLI 自己的登入流程（例如 `codex login`），成功後自動存成新帳號，沒完成則還原原本的登入。
- **切換到下一個**、**更新存檔**、**還原上次切換前**：對應命令列的 `next`、`sync`、`restore`。
- 視窗回到前景時會自動重新整理，所以在終端機做的變更也會反映出來。
- 有按鈕不能按時，工具列下方會列出每個按鈕停用的原因。最常見的是該 CLI 還沒安裝，這時會一併顯示安裝指令。

### Claude 桌面 App（`claude-desktop`）

除了命令列工具，AIOM 也能切換 **Claude 桌面 App** 本身的帳號，不需要安裝任何 CLI。它和 Claude Code CLI（`claude`）的登入是分開的兩回事，在 AIOM 裡也是兩個 provider。

- **切換時會先關閉 Claude**：App 執行中會把登入留在記憶體並在結束時寫回，所以 AIOM 會正常關閉 Claude、備份並替換登入資料，再自動重新開啟。Claude 裡進行中的對話與工作會被中斷（包括在 Claude 裡執行的 Claude Code 工作階段），重新開啟後可從側邊欄接回。AIOM 會先跳出確認。
- **登入新帳號**：AIOM 會備份目前的登入、登出並重新開啟 Claude；你在 Claude 裡登入另一個帳號後回到 AIOM，就會自動存成你取的名稱。
- **第一次切換時 macOS 會詢問**是否允許 AIOM 控制 Claude（「自動化」權限），請按允許。若曾拒絕，可到「系統設定 → 隱私權與安全性 → 自動化」開啟。
- **管理的內容**：`~/Library/Application Support/Claude/` 底下 `config.json` 的 `oauth:tokenCacheV2`、`oauth:tokenCache`、`lastKnownAccountUuid` 欄位、`Cookies`，以及 `Local Storage`、`Session Storage`、`IndexedDB`、`WebStorage` 資料夾。MCP 設定、擴充功能、工作階段等其他資料都不會動。
- 這些資料由這台 Mac 鑰匙圈裡的「Claude Safe Storage」金鑰加密，所以存檔只能在同一台 Mac 上使用，搬到別台無效。
- 畫面上顯示帳號的**信箱**，取自 Claude 網頁版快取在 `IndexedDB` 裡的帳號資料（AIOM 能讀 LevelDB 與 Snappy 壓縮過的格式；未使用中的帳號則從它的存檔讀取，只讀不改）。不過 AIOM 實際是用**帳號 ID** 辨識帳號：那份快取隨時可能被壓縮成讀不到的格式，信箱只拿來顯示，讀不到時改顯示「帳號 ID 0e58fc24…」，不會因此把同一個人當成新帳號。

命令列也可以操作：

```bash
aiom login claude-desktop work
```

```bash
aiom use claude-desktop work
```

### Antigravity（`antigravity`）

Google 的 Antigravity 桌面 App 和 Antigravity CLI（`agy`）**共用同一份登入**，都由這個 provider 管理。做法和 Claude 桌面 App 相同：

- **切換時會先關閉 Antigravity**，換好登入再自動重新開啟；Antigravity 裡進行中的對話與工作會被中斷，AIOM 會先確認。
- **登入新帳號**：AIOM 會備份並清掉目前的登入，再重新開啟 Antigravity；在 Antigravity 裡登入另一個 Google 帳號後回到 AIOM，就會自動存成你取的名稱。
- **管理的內容**：Keychain 的 `gemini` / `antigravity` 項目（Antigravity 的 Google 登入，帳號以其中的信箱辨識），以及 `~/Library/Application Support/Antigravity/` 底下 `app_storage.json` 的上次登入名稱欄位與 `credential-user-scope`。對話、專案與其他設定都不會動。
- **Antigravity CLI**：切換帳號會一起換掉 `agy` 用的登入。AIOM 不會關閉終端機裡的 `agy`；它開著時，視窗會在切換、登入新帳號與還原前提醒你先結束它（命令列則在切換後警告），因為它會繼續用原本的帳號，也可能把舊登入寫回來。登入新帳號仍在桌面 App 裡進行。
- 這個 provider 需要 Keychain；設定 `AIOM_NO_KEYCHAIN` 時不會管理任何東西。

### Grok Bot（`grok-bot`）

xAI 的 Grok Bot 桌面 App（Anysphere 製作的 Electron App，bundle id `com.anysphere.sand`）是另一個 provider，和 Grok CLI 的登入彼此獨立。做法和 Claude 桌面 App 相同：切換時先關閉 Grok Bot、換好登入再重開；「登入新帳號」在 Grok Bot 裡進行。

- **管理的內容**：`~/Library/Application Support/Grok Bot/` 底下 `sand-secrets.json` 的 `cursor-accounts`（登入 token）、目前帳號的 `account-slot`、`gateway-descriptor.json`、`Cookies`，以及 `~/.grokbot/` 的 `settings.json` 帳號範圍欄位與 `local-exec-daemon-credential.json`。
- **不會動**：`sand-secrets.json` 裡的機器 ID 與本機加密金鑰（這台 Mac 對 Grok Bot 而言一直是同一台裝置），以及各帳號自己的對話與設定。
- 帳號以 Grok Bot 的帳號 ID（`grok|user_…`）辨識，畫面上顯示**信箱**：信箱在 Grok Bot 以這台 Mac 鑰匙圈「Grok Bot Safe Storage」加密的帳號資料裡，AIOM 在記憶體中解開來讀（未使用中的帳號從存檔讀，只讀不改）。**第一次時 macOS 可能會詢問 `security` 能否存取「Grok Bot Safe Storage」**，按「允許」即可；拒絕的話只是改顯示帳號 ID。
- Grok Bot 的 Computer Use 服務是獨立程式，切換時不會被關閉。

### Grok Build（`grok-build`）

xAI 的 Grok Build 是 Cursor 編輯器的 xAI 版（沿用 Cursor 的 bundle id `com.todesktop.230313mzl4w4u92` 與資料夾），登入和 Grok CLI、Grok Bot 都彼此獨立。做法和 Grok Bot 相同：切換時先關閉 Grok Build、換好登入再重開；「登入新帳號」在 Grok Build 裡進行。

- **管理的內容**：`~/Library/Application Support/Cursor/User/globalStorage/state.vscdb` 裡 key 以 `cursorAuth/` 開頭的資料列（登入 token、快取的信箱與方案等）。同一個資料表裡的編輯器設定、專案與對話都不會動。`cursorAuth/` 底下若存了 OpenAI API key，也算在登入裡，會跟著帳號切換。
- token 在資料庫裡是以這台 Mac 鑰匙圈「Cursor Safe Storage」的金鑰加密，每個帳號都用同一把，所以 AIOM 只搬動資料列、不需要解密。
- 帳號以 Grok Build 的帳號 ID（`grok|user_…`）辨識，畫面上顯示**信箱**；有 `cursorAuth/refreshToken` 才算已登入。
- 額度只顯示**方案**（例如 Premium），見下方「使用額度」。

### OpenCode 桌面 App（OpenCode.app）

OpenCode 的桌面 App（bundle id `ai.opencode.desktop`）內建一份 OpenCode CLI，啟動時跑的是同一個背景服務、讀的是同一個 `opencode.db`，所以它和 CLI **共用登入**，都由 `opencode` 這個 provider 管理。App 開著時，AIOM 切換 OpenCode 帳號會先正常關閉它（連同它的背景服務），換好登入後再重新開啟；App 會自己把服務啟動起來。登入新帳號仍用 `opencode auth login`。只裝了 App、沒裝 CLI 時，AIOM 會改用 App 內建的 `opencode-cli` 停止背景服務。

### Codex App（ChatGPT.app）

OpenAI 的 Codex 桌面 App（安裝後叫 **ChatGPT.app**，舊版叫 Codex.app）和 Codex CLI 共用 `~/.codex/auth.json`，並在執行中把登入留在記憶體。所以 Codex App 開著時，AIOM 切換 `codex` 帳號或用 `codex login` 登入新帳號，都會先正常關閉它，換好登入後再自動重新開啟；App 沒開就不會去開它。App 裡進行中的工作會被中斷，AIOM 會先跳出確認。第一次 macOS 會詢問是否允許 AIOM（或從終端機登入時的「終端機」）控制 ChatGPT，請按允許。在終端機裡執行中的 `codex` 工作階段仍要自己重新啟動。

App 從 Finder 啟動時會向登入 shell 詢問 `PATH`，因此裝在 `~/.local/bin`、Homebrew、npm、cargo 等位置的 CLI 都找得到。

想先看介面而不碰任何真實登入，可以用瀏覽器開啟示範模式（假資料）：

```bash
python3 -m http.server 4173 --directory app/ui
```

然後開啟 <http://localhost:4173>。

## 命令列工具

```bash
cargo install --path .
```

或只編譯不安裝，執行檔會在 `target/release/aiom`：

```bash
cargo build --release
```

## 快速上手

```bash
# 1. 先用原本的 CLI 正常登入（例如 codex login），然後存成帳號
aiom add codex work

# 2. 登入第二個帳號並存檔：aiom 會先備份目前登入、呼叫 codex login、成功後自動儲存
aiom login codex personal

# 3. 切換
aiom use codex work
aiom use codex            # 不給名稱會列出清單讓你選
aiom next codex           # 輪到下一個帳號（額度用完時很方便）

# 4. 總覽
aiom status
```

`aiom status` 會列出每個 provider 的 CLI 是否安裝、目前登入的身分、使用中的帳號與已儲存的帳號數：

```text
PROVIDER  CLI        LIVE LOGIN     ACTIVE ACCOUNT  SAVED
claude    installed  me@home.io     personal        2
codex     installed  work@corp.com  work            2
grok      not found  not logged in  -               0
opencode  installed  logged in      (not saved)     0
```

## 指令

| 指令 | 說明 |
| --- | --- |
| `aiom status` | 所有 provider 的總覽（不帶參數執行 `aiom` 也是這個） |
| `aiom providers` | 列出支援的 provider 以及各自管理的憑證位置 |
| `aiom list [provider]` | 列出已儲存的帳號（別名 `ls`） |
| `aiom add <provider> <name>` | 把目前的登入存成帳號（別名 `save`；`--force` 覆寫、`--note` 加註記） |
| `aiom adopt [provider]` | 把所有還沒存過的登入自動存成帳號，名稱取自登入身分（別名 `import`） |
| `aiom use <provider> [name]` | 切換到某個帳號（別名 `switch`） |
| `aiom next <provider>` | 切換到下一個帳號，循環 |
| `aiom login <provider> <name>` | 呼叫該 CLI 自己的登入流程登入新帳號並儲存；失敗會還原原本的登入 |
| `aiom current [provider]` | 顯示使用中的帳號 |
| `aiom sync [provider]` | 把目前登入（含刷新過的 token）更新回使用中帳號的存檔 |
| `aiom rename <provider> <old> <new>` | 重新命名帳號 |
| `aiom remove <provider> <name>` | 刪除帳號存檔，不影響目前登入（別名 `rm`；`-y` 略過確認） |
| `aiom usage [provider]` | 查詢每個帳號的使用額度（支援 `codex`、`claude-desktop`、`claude`），見下方「使用額度」 |
| `aiom restore <provider>` | 還原上一次切換前的登入狀態 |
| `aiom path` | 顯示 aiom 的資料目錄 |

provider 名稱可以只打唯一的前綴，例如 `aiom use cl work` 等同 `aiom use claude work`。

## 支援的 provider 與管理的憑證

| Provider | 管理的內容 | 路徑可由環境變數改變 |
| --- | --- | --- |
| `claude-desktop` | Claude 桌面 App 的登入（見上方「Claude 桌面 App」），切換時會關閉並重新開啟 Claude | — |
| `claude` | macOS：Keychain 的 `Claude Code-credentials`；其他系統：`~/.claude/.credentials.json`。另外加上 `~/.claude.json` 裡的 `oauthAccount` 欄位（檔案其他內容不動）。帳號以登入資料本身記錄的 `accountUuid` 辨識（`.claude.json` 可能落後於新的登入，只有帳號 ID 相符時才採用它的信箱）。`oauthAccount` 這個欄位也會被 Claude Desktop 內建的 Claude Code 改寫成 Desktop 的帳號，所以 AIOM 只在它與該登入是同一帳號時才一起存檔；切換到沒存它的帳號時，保留檔案裡原本的內容 | `CLAUDE_CONFIG_DIR` |
| `codex` | `~/.codex/auth.json`（Codex App 也用這份，見上方「Codex App」），Codex App 執行中時切換會關閉並重新開啟它 | `CODEX_HOME` |
| `antigravity` | Antigravity 桌面 App 與 CLI（`agy`）共用的登入（見上方「Antigravity」），切換時會關閉並重新開啟 Antigravity | — |
| `grok` | `~/.grok/auth.json` | `GROK_HOME` |
| `grok-bot` | Grok Bot 桌面 App 的登入（見上方「Grok Bot」），切換時會關閉並重新開啟 Grok Bot | — |
| `grok-build` | Grok Build 的登入：`state.vscdb` 裡 `cursorAuth/` 開頭的資料列（見上方「Grok Build」），切換時會關閉並重新開啟 Grok Build | — |
| `opencode` | OpenCode 2.x（CLI 與桌面 App 共用）：`~/.local/share/opencode/opencode.db` 裡的登入資料表（`account`、`control_account`、`credential`、`account_state`），對話與專案等其他資料表不動；切換時會先用 `opencode service stop` 停止背景服務，換好後再 `opencode service start`。1.x 的 `~/.local/share/opencode/auth.json` 也一併管理 | `XDG_DATA_HOME`、`XDG_STATE_HOME` |

執行 `aiom providers` 可以看到在你的機器上實際解析出的路徑，以及每一項目前是否存在。

### 自訂 provider

在 `~/.aiom/providers.toml` 可以新增其他工具，或用相同的 `id` 覆寫內建定義（例如你用的是把憑證放在別處的第三方 Grok CLI）：

```toml
[[provider]]
id = "qwen"
name = "Qwen Code"
binary = "qwen"              # 用來判斷 CLI 是否已安裝
login = ["qwen"]             # aiom login 要執行的指令
install = "npm install -g @qwen-code/qwen-code"   # 選填：CLI 未安裝時，App 會顯示這個安裝指令

[[provider.artifact]]
type = "file"                # 整個檔案都屬於登入狀態
path = "~/.qwen/oauth_creds.json"

[[provider.artifact]]
type = "json-keys"           # 只管理 JSON 檔中的某些欄位（可用 a.b.c 路徑）
path = "~/.qwen/settings.json"
keys = ["security.auth"]

# [[provider.artifact]]
# type = "keychain"          # macOS Keychain 的 generic password
# service = "some-service"
# account = "some-account"   # 省略時使用系統使用者名稱

[[provider.identity]]        # 選填：如何顯示目前登入的是誰
path = "~/.qwen/oauth_creds.json"
key = "id_token"
jwt_claim = "email"          # 省略 jwt_claim 則直接取該欄位的字串
```

`file` 與 `keychain` 預設 `primary = true`（存在即視為已登入），`json-keys` 預設 `primary = false`。

## 使用額度

AIOM 可以顯示每個帳號的使用額度，支援 **Codex**、**Claude Desktop**、**Claude Code**、**Antigravity**、**Grok CLI**、**Grok Bot**、**Grok Build**（只有方案）與 **OpenCode**。

**Codex**：5 小時與每週額度——已用百分比、何時重置、方案（Plus、Pro…），以及持有幾張**重置券**、各自何時到期（額度用完時可在 Codex App 裡用來重置額度；「現在可用」表示這個帳號此刻就能用）。用完的帳號會標示「額度已用完」，方便挑還有額度的帳號切換。AIOM 只顯示重置券，不會替你使用。

**Claude Desktop、Claude Code**：5 小時與每週額度（方案有分模型的每週額度時，也會顯示 Opus、Sonnet 各自的用量）、何時重置、方案（Pro、Max…）。做法和 Claude Code 的 `/usage` 相同：向 `https://api.anthropic.com/api/oauth/usage` 查詢。Claude Desktop 的登入以這台 Mac 鑰匙圈裡的「Claude Safe Storage」加密，AIOM 要先讀出這把金鑰才能解開存檔，所以**第一次查詢時 macOS 可能會詢問 `security` 能否存取「Claude Safe Storage」**，按「允許」即可（按「拒絕」只會讓 Claude 的額度顯示查詢失敗）。

**Claude Desktop 的免費重設**：Claude 有時會送「上限重設」（例如「完整重設」，按「免費重設」可一次重設 5 小時與每週額度），AIOM 會列出每個帳號還有幾次、各自何時到期，和 Codex 的重置券顯示在同一個位置。這份資料 Claude 只給 claude.ai 網頁（`usage?cedar_ember=1`），上面的 OAuth 查詢會回答「不適用」，所以 AIOM 是**讀 Claude Desktop 自己的 HTTP 快取**：在 Claude Desktop 打開「設定 → 用量」時，它問到的結果會留在快取裡（`~/Library/Application Support/Claude/Cache/Cache_Data`，zstd 壓縮），AIOM 依帳號的組織 ID 找出最新一份來讀，完全不連網。所以數字是**上次打開那個頁面時**的樣子：畫面會標出時間，超過一天會標成「可能已過時」；沒在 Claude Desktop 打開過用量頁面的帳號不會顯示。AIOM 只顯示，不會替你使用。

- 視窗：打開「Codex」或「Claude Desktop」頁就會自動查詢，結果保留 5 分鐘；按「已儲存的帳號」右邊的「更新額度」可立即重新查詢。
**Antigravity**：方案（例如 Pro），以及和 Antigravity 的「View Usage」相同的額度：Gemini 模型、Claude 與 GPT 模型各自的 5 小時與每週限制，含已用百分比與重置時間。這是**問你 Mac 上正在執行的 Antigravity**：透過它寫給本機程式的 `~/.gemini/antigravity/daemon/hub_*.json`（連接埠與本機 CSRF 驗證碼）呼叫它語言服務的 `GetUserStatus` 與 `RetrieveUserQuotaSummary`，完全不連外、也不使用任何 token。Antigravity 沒開、但裝了 Antigravity CLI 時，改為執行 `agy usage --output-format json`，由 CLI 自己向 Google 查詢（必要時它會更新自己的登入）；這時不顯示方案。兩種方式都只查得到 **Antigravity 目前登入的帳號**；其他存著的帳號切換過去就看得到。（直接向 Google 查詢行不通：它把外部程式當成 Gemini CLI 拒絕，或缺少只有 Antigravity 拿得到的專案 ID。）

**Grok CLI**：顯示 Grok `/usage` 的資料，向 `https://cli-chat-proxy.grok.com/v1/billing?format=credits` 查詢。Grok 只回報每週計費週期與按量付費的用量，**不提供 SuperGrok 方案本身用了多少**；有設按量付費上限時顯示已用幾 %，沒設則顯示沒有額度限制。同樣只在登入還沒過期時查（Grok 的登入約 7 天）。

**Grok Bot**：每週額度已用百分比、何時重置與方案。這是 Grok Bot **自己快取**在磁碟上的數字（每個帳號各一份），AIOM 直接讀取，完全不連網、不使用 token；畫面會標出快取時間，超過 1 小時會標成「可能已過時」，在 Grok Bot 打開用量頁面就會更新。（無法即時查詢：Grok Bot 的用量介面需要它自己的用戶端驗證，AIOM 不冒充它。）沒在 Grok Bot 裡用過的帳號還沒有快取，會顯示說明。

**Grok Build**：只顯示方案（例如 Premium，訂閱不是有效狀態時會一併標出）。方案是 Grok Build 和登入一起存在本機的資料，每個帳號從自己的存檔讀，不連網。Grok Build 沒有在本機留下已用多少的數字，向服務查詢又需要只有 Grok Build 自己能產生的請求簽章，所以 AIOM 不顯示用量。

**OpenCode**：登入 OpenCode Console 的帳號會顯示 **OpenCode Go** 訂閱的滾動、每週、每月額度，以及工作區 **Console 預算**的已花金額與上限（向 `https://opencode.ai/zen/go/v1/usage` 與 `…/console/api/policies/current-budgets` 查詢）。沒有 Go 訂閱也沒設預算時會直接說明。只連接其他服務（例如 Anthropic、OpenAI 的 API key）的 OpenCode 帳號沒有額度可查。同樣只在登入還沒過期時查。

- 命令列：`aiom usage`，或指定 provider，例如 `aiom usage codex`、`aiom usage claude-desktop`、`aiom usage antigravity`、`aiom usage grok`。

```text
codex (Codex)
   ACCOUNT   PLAN  USED                                                   RESET VOUCHERS
*  work      plus  5h 12%, resets in 2h 59m; week 41%, resets in 2d 23h  2
   personal  plus  5h 0%, resets in 5h 0m; week 100%, resets in 19h 59m  1 (usable now)
```

Codex 的做法和 Codex CLI 與 Codex App 顯示額度時相同：用該帳號的登入向 `https://chatgpt.com/backend-api/wham/usage` 查詢，重置券的到期時間則向 `…/wham/rate-limit-reset-credits` 查詢（只讀，AIOM 不會使用重置券）。

- **只讀**：使用中的帳號用目前的登入（最新），其他帳號用存檔；只在記憶體裡讀取，不會刷新或改寫任何憑證。
- 每個帳號的憑證只送到該服務自己的伺服器（OpenAI 或 Anthropic），經由 `curl` 的標準輸入傳遞，不會出現在指令列上；解密 Claude Desktop 存檔的金鑰只在記憶體中使用。
- **Codex**：存檔的登入過期（約 10 天）時，AIOM 會照 Codex CLI 的方式（開源 Codex 的公開用戶端 ID）向 `auth.openai.com` 換新 token，**立刻寫回該帳號的存檔**再查額度；使用中的那份登入留給 Codex 自己換新。refresh token 是一次性的：換新後舊的失效，所以若其他工具（例如 CodexPoolManager）也存了同一份登入，它那份會失效。token 還沒到期卻被服務拒絕（登入被撤銷）時，也會先換新一次。換新被拒（例如那份登入已在別處換新或登出）時，會顯示原因並提供「重新登入」按鈕，存檔不變。
- **Claude Code**：同樣的做法——存檔的登入過期（access token 只有幾小時）時，照 Claude Code 的方式（它的公開用戶端 ID）向 `platform.claude.com` 換新、立刻寫回存檔再查；使用中的那份留給 Claude Code。換新被拒時顯示原因與「重新登入」按鈕。
- 其他服務的存檔登入過期或已在別處登出時，會顯示「已過期」。切換到那個帳號用一次，Codex 或 Claude 就會更新登入。
- 這些都不是 OpenAI、Anthropic、Google、xAI 公開文件中的 API，日後可能變動。

## 運作方式與安全性

- 帳號存檔位於 `~/.aiom/profiles/<provider>/<帳號>/`，目錄權限 `0700`、檔案 `0600`。可用環境變數 `AIOM_HOME` 改變位置。
- 來自 Keychain 的憑證存檔時仍放在 Keychain（service 名稱為 `aiom:<provider>:<帳號>`），不會以明文寫到磁碟。
- 桌面 App 會自動儲存尚未存過的登入；命令列的 `status`、`list` 等查詢指令則維持唯讀，要自動儲存請明確執行 `aiom adopt`。儲存只會讀取目前的登入，不會改動它。
- **切換前一定先備份**目前的登入到 `~/.aiom/backups/<provider>/`（保留最近 10 份），可用 `aiom restore` 還原。
- 切換時會先把目前登入**同步回**使用中的帳號，因為各 CLI 會就地刷新 token，線上那份才是最新的。
- 如果目前登入的身分和使用中帳號不同（例如你直接在 CLI 裡登入了別的帳號），aiom **不會**用它覆寫既有帳號，只會備份並提出警告。
- 對已存的帳號「重新登入」時，如果登進來的是另一個身分（例如瀏覽器仍登入著別的帳號），aiom **不會**存下它，會放回原本的登入並告訴你實際登入的是誰。可以先在瀏覽器登出，或用無痕視窗再試。
- 切換到已經在使用中的帳號不會做任何事，避免把刷新過的 token 換回舊的；需要強制還原存檔時加 `--force`。
- 所有寫入都是先寫暫存檔再 rename，其他程式不會讀到寫到一半的憑證。
- 除了查詢使用額度（見上方「使用額度」，只連到該服務自己的伺服器），aiom 不會連上網路，也不會把任何資料送出去。

切換後請重新啟動正在執行中的 CLI 工作階段，它們才會讀到新的登入。

## 已知限制

- **Claude Code + `CLAUDE_CONFIG_DIR`（macOS）**：設定此變數時 Claude Code 可能使用不同名稱的 Keychain 項目，aiom 目前只處理預設的 `Claude Code-credentials`。
- **Codex**：若在 `config.toml` 設定 `cli_auth_credentials_store = "keyring"`，憑證不在 `auth.json`，目前不支援。
- **OpenCode 執行中的工作階段**：切換時背景服務會停止並重新啟動，已開著的 `opencode` 視窗可能要重開才會用新帳號。
- Keychain 支援僅限 macOS；Linux / Windows 上使用各 CLI 的檔案型憑證。
- 第一次讀取其他程式建立的 Keychain 項目時，macOS 可能會跳出授權視窗。

## 開發

核心與命令列的測試：

```bash
cargo test
```

靜態檢查（CI 也會跑，有警告就算失敗）：

```bash
cargo clippy --workspace --all-targets -- -D warnings
```

桌面 App 的測試：

```bash
cargo test -p aiom-app
```

App 自我檢查：實際開啟視窗、載入頁面、向後端取得資料，印出第一個畫面的文字後結束（成功時結束碼為 0）：

```bash
AIOM_SELFTEST=1 dist/AIOM.app/Contents/MacOS/AIOM
```

測試全部在暫存目錄與記憶體內的假 Keychain 上執行，不會碰到真實的家目錄或 Keychain。手動試玩時也可以這樣隔離：

```bash
HOME=/tmp/aiom-sandbox AIOM_NO_KEYCHAIN=1 cargo run -- status
```

原始碼結構：

| 檔案 | 內容 |
| --- | --- |
| `src/provider.rs` | 內建與自訂 provider 的定義 |
| `src/artifact.rs` | 三種憑證載體：整個檔案、JSON 欄位、Keychain 項目 |
| `src/ops.rs` | 儲存、切換、同步、登入、還原等操作 |
| `src/store.rs` | aiom 自己的資料目錄格式 |
| `src/secrets.rs` | Keychain 存取（透過系統的 `security` 工具） |
| `src/cli.rs` | 指令列介面 |
| `app/src/main.rs` | 桌面 App 的後端（Tauri 指令）；帶參數啟動時等同 `aiom` 命令列 |
| `app/ui/` | 桌面 App 的介面（HTML / CSS / JS，無需建置工具） |
| `scripts/bundle-macos.sh` | 編譯並組出 `dist/AIOM.app` |
| `scripts/make-icon.py` | 產生 App 圖示 |

## 授權

MIT，見 [LICENSE](LICENSE)。
