---
title: "CLI 參考"
description: "控制器、執行器與 garcon-cli 的選項、指令語法與範例。"
---

`garcon-cli` 透過已經在執行中的伺服器控制一般的 Garcon 聊天。從 CLI 啟動或繼續的聊天會保留在 SPA 中，並附上它們的工具、權限要求、對話記錄、佇列和「停止」控制項。在 CLI 啟動的輪次中，指令稿也可以要求核准。只有使用瀏覽器的人才能決定。啟用驗證時，必須先登入。

範例中直接使用二進位檔名稱來呼叫原生執行檔：`garcon-controller`、`garcon-executor` 和 `garcon-cli`。發行套件將它們放在 `bin/` 中；在原始碼簽出目錄中執行 `bun run rust:build` 會將它們放到 `target/release/`。它們在執行時都不需要 Bun。`garcon-controller` 會以旁邊的 `garcon-executor` 作為本機執行器執行；同一個二進位檔就是遠端工作程序。

## Python 評估器 {#python-evaluator}

控制器會評估[工作流程](workflow-engine.md)，即使本機執行器已被停用也一樣。來源執行器則負責評估[聊天指令稿](garcon-script.md)和訊號產生指令稿。評估器已內建在兩種主機程式中，包括[獨立的 Linux 執行器](executor/static-linux.md)。你不需要另外安裝評估器或系統 Python。

在每一次評估過程中，主機都會啟動一份自己可執行檔的全新、受隔離的副本，並傳入唯一的私有參數 `--script-worker`。Garcon 透過私人的標準輸入提供請求，並從標準輸出讀取回覆。請把這個模式留給 Garcon 使用。執行 `garcon-controller --licenses` 或 `garcon-executor --licenses` 可顯示第三方授權聲明。

如果評估無法使用，請檢查受影響主機的可執行檔雜湊值與權限。確認該服務能啟動自己的可執行檔並套用程序隔離。修復後請重新啟動受影響的主機以重新探測。對於聊天指令稿和訊號，還請檢查執行器就緒狀態與大量傳輸連線能力。重試之前，請先檢閱任何不確定的影響。

## 伺服器設定 {#server-configuration}

```bash
garcon-controller --port 8080 --bind-address 127.0.0.1 \
  --project-base-dir /path/to/repos
```

常用選項與環境變數：

- `GARCON_PORT` / `--port`：監聽連接埠。設為 `0` 可使用隨機連接埠。
- `GARCON_BIND_ADDRESS` / `--bind-address`：伺服器繫結位址。
- `GARCON_BASE_PATH` / `--base-path`：網頁應用程式、API 與 WebSocket 的 URL 掛載路徑。預設為來源根目錄；需要重新啟動，不需要重新建置。
- `GARCON_PUBLIC_URL` / `--public-url`：用於執行器導入與分享頁面中繼資料的外部 HTTP(S) 基底 URL。它的路徑部分必須與設定的基底路徑相符。
- `GARCON_LOCAL_EXECUTOR` / `--with-local-executor`、`--without-local-executor`：控制器是否將本機作為受管理的 `garcon-executor` 子程序執行（預設開啟）。停用時，本機會被列為無法使用，聊天則在遠端執行器上執行。
- `GARCON_EXECUTOR_BINARY` / `--executor-binary`：本機工作程序的二進位檔（預設：控制器旁邊的 `garcon-executor`；不會搜尋 `PATH`）。找不到二進位檔會導致啟動失敗。
- `GARCON_MAX_SESSIONS` 設定整個控制器範圍（跨本機與遠端執行器）的工作階段上限。預設為 50。設為 `0` 表示不限工作階段數量。[工作流程步驟](workflow-engine.md#session-capacity)只在需要啟動新的代理程式工作階段時才會等待。繼續現有工作階段會略過這項檢查。
- `GARCON_TRUST_PROXY` / `--trust-proxy`：在速率限制中使用 `X-Forwarded-For` 和 `X-Real-IP` 作為用戶端位址。只在會覆寫這些標頭的 Proxy 後方設定它。
- `GARCON_CONFIG_DIR` / `--config-dir`：基底設定目錄。預設為 `HOME` 下的 `~/.garcon`；Windows 使用 `%USERPROFILE%\.garcon` 並忽略 `HOME`。
- `GARCON_WORKSPACE` / `--workspace`：設定目錄下具名的工作區。
- `GARCON_WORKSPACE_DIR` / `--workspace-dir`：明確指定的工作區目錄。
- `GARCON_PROJECT_BASE_DIR` / `--project-base-dir`：檔案系統存取邊界。
- `GARCON_TERMINAL_SHELL`：終端機工作階段使用的 shell。
- `CLAUDE_BINARY`、`AMP_BINARY`、`FACTORY_BINARY`：原生 CLI 路徑覆寫。
- `GARCON_CODEX_CLI`：此執行器上的 Codex 可執行檔，包括裝置登入在內。預設為服務 `PATH` 上的 `codex`（Windows 上為 `codex.exe`）。App-server 需要 Codex 0.180.0 或更新版本。
- `GARCON_CURSOR_BINARY`：Cursor Agent CLI 覆寫。
- `GARCON_FX_BINARY`：所選執行器上的 Vercel fx 程式設計代理程式 CLI 覆寫。預設為 PATH 上的 `fx`。請參閱 [Vercel fx](fx.md)。
- `CURSOR_API_KEY`：用於原生工作階段的 Cursor Agent API 金鑰。
- `GARCON_ANTIGRAVITY_BINARY`：Antigravity CLI（`agy`）覆寫；預設為 `PATH` 上的 `agy`。如果包裝程式攔截了 ACP 命令，請將此變數設為執行器上 `agy` 執行檔的絕對路徑。
- `GARCON_ANTIGRAVITY_AUTH_METHOD`：Antigravity 登入方式：`oauth-personal`、`gemini-api-key` 或 `agent-platform`。當設定了 `GEMINI_API_KEY` 時預設為 `gemini-api-key`，否則為 `oauth-personal`。不再支援 `oauth-business`；企業帳號請使用 `oauth-personal`。
- `GEMINI_API_KEY`：用於 Antigravity 工作階段的 Gemini API 金鑰。請參閱 [Antigravity](antigravity.md)。
- `GARCON_PI_BINARY` / `PI_BINARY`：此執行器上的 Pi 可執行檔。聊天、單次查詢與模型探索都會使用相同的覆寫路徑，或使用服務 `PATH` 上的 `pi`。參考用的 CLI 版本為 Pi 1.12.0；Garcon 不會安裝 Pi SDK。
- `PI_CODING_AGENT_DIR`：此執行器上 Pi 的設定與資料目錄（預設：`~/.pi/agent`）。
- `PI_CODING_AGENT_SESSION_DIR`：選用的覆寫，僅針對工作階段目錄。

對於 Codex 和 Pi，單純的可執行檔名稱會使用 `PATH`。像 `./tools/codex` 這樣的相對路徑是相對於執行器服務的工作目錄，而不是聊天專案或登入目錄。

Pi 的包裝指令稿必須等到 `pi --list-models` 完成後才能結束。包裝指令稿和擴充功能在回傳前應該先停止它們的輔助程序。在 POSIX 上，Garcon 會停止 Pi 的程序群組，但不會停止已脫離該群組的輔助程序。在 Windows 上，上層程序結束後 Garcon 無法可靠地停止輔助程序。在任一平台上，只要有殘留的輔助程序讓 Pi 的 stdout 或 stderr 保持開啟，就可能導致探索在 20 秒後逾時。

執行 `garcon-controller --help` 可查看完整的伺服器選項清單。

明確的旗標優先於環境變數；非空的環境變數值優先於預設值。控制器、執行器與 CLI 共用 `--config-dir` / `GARCON_CONFIG_DIR`，預設為 `~/.garcon`。相對根目錄會以程序的目前工作目錄為基準解析。工作區選項只設定控制器的儲存空間，不設定 CLI 探索或執行器儲存空間。

## 路徑前綴部署 {#path-prefix-deployments}

同一個預建應用程式可以在 `/`、`/garcon/`，或像 `/tools/garcon/` 這樣的巢狀掛載路徑下運作。在啟動時設定控制器：

```bash
garcon-controller --base-path /tools/garcon \
  --public-url https://garcon.example.com/tools/garcon/
```

前綴必須以 `/` 開頭，並且只能包含未跳脫的英文字母、數字、點、連字號、底線、波浪號和 `/` 分隔符號。路徑區段不得為空，也不得為單點或雙點。單一尾隨斜線會被正規化；`/` 代表選擇根掛載。不帶尾斜線的基底掛載會重新導向到帶尾斜線的 URL，並保留查詢字串。設定掛載路徑之外的請求會回傳 404。

請透過 Garcon 提供正式版建置，而不是用 `vite preview` 或一般的靜態伺服器：執行時期的掛載路徑是由 Garcon 在 HTML 啟動頁中注入的。帶雜湊值的資產會原樣提供。

反向 Proxy 必須保留前綴，並為 `/ws` 和 `/ws/browser-preview` 轉發 WebSocket 升級與子通訊協定。每個觀看中的用戶端請允許兩個同時的連線。如果聊天正常但瀏覽器預覽一直重新連線，請檢查第二個路由及其升級標頭。請讓標頭不要進入存取記錄，因為標頭攜帶了認證資訊和單次使用的票證。

例如，nginx 的 `location /tools/garcon/` 搭配 `proxy_pass http://127.0.0.1:8080`（結尾不加斜線）會轉發原始路徑。不要去掉前綴或改寫回應主體。轉發標頭絕不會決定掛載路徑。當 TLS 在上游終結時，請用 `--public-url` 設定外部的方案與主機。

掛載路徑適用於公開的 HTTP 和 WebSocket，不適用於私人的 CLI 端點。執行器的私人 CLI 閘道和獨立監聽端維持不變。部署時假設每台伺服器／來源只有一個 Garcon 執行個體；URL 前綴並不能隔離瀏覽器儲存空間。將現有安裝移到另一個前綴時，請先關閉其分頁，並在重新開啟之前清除舊的 Service Worker 註冊與網站資料。這同時也會清除瀏覽器本機的偏好設定與草稿，但不會清除伺服器端的聊天。

## 執行器連線 {#executor-connections}

在反向 Proxy 後方的控制器上設定 `--base-path /garcon` 搭配 `--public-url https://controller.example.com/garcon/`（或對應的環境變數）。旗標優先；產生 `wss://controller.example.com/garcon/executor/<id>` 時會保留基底路徑。沒有設定時，已驗證的管理請求中經過驗證的 `Host` 與實際的 HTTP(S) 方案會提供盡力而為的建議值。不使用轉發標頭。這無法推斷外部 TLS 終結或 Proxy 路徑改寫：請明確設定那些項目。執行器手動儲存的完整 URL 會覆寫產生的預設值。對於無法使用的位址，或沒有明確選擇不使用 TLS 的 WS，系統不會產生範例 URL，且「複製」按鈕會停用。變更公開基底 URL 不會輪替執行器密鑰。TLS 政策的編輯會保留繼承來的公開 URL。在連線 PATCH 請求中，省略 `connectionUrl` 可保留目前的位址與密鑰；明確提供 URL 則會設定一個覆寫值。變更方向必須提供明確的 URL。

你可以從「執行器」對話方塊或下方列出的 CLI 管理指令新增執行器。對於連線到控制器的執行器，請透過 `GARCON_CONTROLLER_URL` 提供完整的已產生 URL。請使用私人的服務環境檔案或密鑰管理工具，不要把認證資訊以明碼指派留在 shell 歷程記錄中。例如，將權限為 mode-0600 的檔案讀入環境變數：

```bash
GARCON_CONTROLLER_URL="$(cat /private/controller-connection-url)" \
garcon-executor \
  --config-dir "$HOME/.garcon" --project-base-dir /path/to/repos
```

該值是一個 `wss://...#secret=...` URL。不再接受 `--connect`。工作程序會在執行環境啟動前讀取並清除這個變數，並將其值排除在供應商和 PTY 子程序的環境之外。PTY 會明確收到一個空值變數，因為它們原生的啟動器會繼承那些在環境覆寫中被省略掉的變數。初始環境仍然可能被具特權的程序檢視，或被診斷工具保留。

對於連線到工作程序的控制器，請啟動一個 TLS 監聽端：

```bash
garcon-executor --listen 19781 --bind-address 0.0.0.0 \
  --tls-cert /private/fullchain.pem --tls-private-key /private/key.pem \
  --config-dir "$HOME/.garcon" \
  --project-base-dir /path/to/repos
```

或者，在受存取控制的 TLS Proxy 後方，或在受信任的私人網路中，使用 `--no-tls` 取代這兩個 TLS 旗標。絕不要混用這兩種模式。不完整、無法讀取、無效或不匹配的憑證與金鑰組合會導致啟動失敗。憑證在啟動時載入；更新憑證檔案後請重新啟動工作程序以載入新檔案。

`--advertise-url wss://worker.example.com/executor` 會設定完整的公開端點；它覆寫 `GARCON_EXECUTOR_ADVERTISE_URL`，但不會改變監聽端的 TLS 設定。Proxy 的路徑與查詢字串會被保留。一般的啟動輸出不包含密鑰。明確顯示現有的監聽端認證資訊，然後將它貼到編輯器中：

```bash
garcon-executor connection-url --config-dir "$HOME/.garcon" \
  --advertise-url wss://worker.example.com/executor
```

這個指令既不會啟動工作程序，也不會建立或輪替認證資訊。它的 stdout 輸出屬於敏感資訊。請將萬用字元繫結位址替換為可連線的主機名稱。`ws:` 的顯示 URL 需要 `--no-tls`；同樣地，主動連線的工作程序對於 `ws:` 的控制器 URL 也需要 `--no-tls`，而當控制器 URL 為 `wss:` 時會拒絕該旗標。

一個控制器和一個執行器可以同時在相同的設定根目錄下執行。每個角色持有自己的租用；兩個控制器或兩個工作程序不能共用同一個角色的儲存空間。控制器工作區資料與工作程序資料保持分開，因此切換角色不會覆寫任何一方。工作程序的認證資訊與供應商資料存放在 `<config-dir>/executor` 下；此目錄保留給執行器儲存使用，不是控制器工作區。獨立的工作程序請使用各自的根目錄。既有的預設工作程序儲存位置保持不變。若要遷移舊的 `--workspace-dir /root/executor`，請改用 `--config-dir /root`，而不是 `--config-dir /root/executor`。若使用自訂的資料目錄，請在工作程序停止時，將其內容移到新根目錄下的 `executor` 目錄中。

在控制器下為該執行器設定 CLI 規則，路徑是**設定 > 伺服器 > 執行器**。每一個遠端列的**權限**連結會開啟其 Script 規則和 CLI 規則。新工作程序的內建預設是 CLI 規則「關閉」，同一設定頁中的**預設值**則決定新執行器會取得的規則。唯讀允許讀取聊天中繼資料、對話記錄、工單和排程。特權允許除了「工作區維護」以外的所有操作，並關閉「允許執行器管理」。「管理員」允許所有操作。「自訂」將每項操作設為「允許」或「拒絕」。為 Script 和 CLI 各自獨立選擇範圍。**僅此執行器**將目標、清單和搜尋限制在已驗證的來源執行器。**直接存取其他執行器**則加入任何執行器（包括本機）上已知聊天 ID 或執行器 ID 的存取。「**所有執行器（含共用搜尋）**」另外涵蓋跨執行器的清單與搜尋，以及共用排程。本機使用控制器的私人操作者 CLI，沒有遠端規則或管理開關。接著，該工作程序上的一般 shell 就可以使用相同的根目錄，而不需要執行時期 UUID：

```bash
GARCON_CONFIG_DIR="$HOME/.garcon" garcon-cli list agents
# Explicit flags override the environment:
garcon-cli --config-dir "$HOME/.garcon" --runtime executor list agents
```

**允許執行器管理**是一個獨立的開關，預設為關閉。當 CLI 規則為「關閉」時，它不會產生效果。管理權限代表信任該工作程序的作業系統帳號，讓它可以設定執行器、取得連線認證資訊，並將現有的供應商設定檔指派給本機或其他執行器。它無法變更 CLI 或 Script 授權。停用其中任一種授權都會取消舊的 CLI 授權租用，但不會停止工作程序或其執行中的代理程式。已經揭露給工作程序的供應商認證資訊，無法透過撤銷指派來收回。

工作程序啟動的終端機和供應商子程序會繼承設定根目錄與 `GARCON_RUNTIME=executor`。一般的 shell 預設使用自動選擇（見下文說明）。授權適用於工作程序的作業系統帳號，而不是單一聊天或指令稿。擁有適當授權與全執行器範圍的帳號，可以在其他主機上執行代理程式並回答供應商權限要求。供應商的沙盒可以獨立拒絕存取本機 CLI 端點。

每個執行器連線在 `ws:` 和 `wss:` 上都要求 [Noise NNpsk0 加密](./executor/transport.md)。`garcon-link` 中的 Rust 模組 `noise_ws` 會在每次重新連線時協商新的金鑰。Garcon 在交換應用程式流量之前會先驗證新連線。沒有未加密的回退路徑。請一起升級控制器和所有工作程序。測試向量、互通性測試與整合測試都不能取代安全性稽核。

遠端執行器會對同一個設定好的 URL 使用兩個 socket：主要控制通道與從屬的大量傳輸（Bulk）通道。Proxy 必須允許兩個並行的升級。大量傳輸中斷不會停止原生輪次，也不會將正常的主要連線標記為離線。執行器清單的 `BULK` 欄與詳細面板會分開回報大量傳輸的狀態。檔案內容、大多數 Git 操作、歷程記錄匯入與大型 CLI 操作，會在既有的期限內等待大量傳輸連線最多 20 秒；它們絕不會回退到本機或主要通道。CLI 上下文、輪次回條、「停止」和權限決定都留在主要通道上，並有 64 KiB 編碼 RPC 上限。過大的成功回條輸出會被截短為末尾部分，並附上通知與 `completeness: best-effort`；最終結果與保留的對話記錄則保持完整。其他轉發操作仍保留 1 MiB 請求與 8 MiB 回覆上限。無法送達的變更回覆屬於結果不確定，而不是允許重試。請參閱[執行器傳輸說明](./executor/transport.md)。

WSS 憑證驗證預設為啟用。對外連線執行器的編輯器中的**允許未驗證的 TLS 憑證**，或主動連線的工作程序上的 `--allow-unverified-tls`，只會明確停用外層憑證驗證。Noise 仍然要求共用密鑰。非 TLS 連線需要另外勾選**允許不使用 TLS 連線**（ws://）核取方塊或使用 `--no-tls` 旗標。沒有外層 TLS 時，HTTP 中繼資料和流量時間特徵仍然可被看見；Noise 保護的是執行酬載，而不是瀏覽器介面或其他 HTTP 路由。

請一起升級控制器和工作程序。執行器設定與管理酬載現在使用 `noTls`，取代了 `allowInsecureDevelopment`；已儲存的執行器項目必須在啟動前改用新欄位。舊的啟動旗標會被拒絕，不會被當作別名。控制器一般的 HTTP TLS 設定維持不變。

連線 URL 本身就是認證資訊。其中的 `#secret` 片段在連線到執行端點之前會先被移除，絕不會在升級的 HTTP 標頭、查詢字串或 WebSocket 子通訊協定中傳送。已驗證的管理 API 仍然會攜帶完整的描述；請用 HTTPS 或受信任的私人網路保護瀏覽器到控制器的存取。請讓 URL 保持私密：剪貼簿內容、shell 歷程記錄、程序參數和擷取的導入輸出都可能在本機暴露它。已儲存的監聽端認證資訊與控制器執行器設定需要私人的檔案權限。每個執行器都使用獨立的隨機 32-byte 密鑰；不支援人工選擇的密碼。若發生入侵事件，請先限制網路存取並撤銷工作區的 CLI 存取權。停用執行器或變更其連線需要工作處於閒置狀態；必要時請先停止原生工作，再停用它，並在重新連線前於兩個端點上更換其認證資訊。請參閱[撤銷認證資訊](./security.md#connection-credentials-and-revocation)。日常連線診斷與執行器清單回應會省略認證資訊。

## 執行器管理 {#executor-management}

`garcon-cli executor` 用來設定執行中的控制器。它不會安裝或啟動工作程序。請以 `GARCON_CONTROLLER_URL` 或 `--listen <port>` 執行 `garcon-executor` 來啟動工作程序。每個指令都可以透過直接連到控制器的 HTTP，或獲授權的執行器閘道運作。在後續追蹤某個變更操作時，請保持相同的明確 `--config-dir` 與 `--runtime` 選擇器。

```bash
garcon-cli executor list --json
garcon-cli executor create --label 'Build executor' --direction executor-connects \
  --advertise-url 'wss://controller.example.com/executor/{executorId}' --json
garcon-cli executor connection <executor-id> --output ./worker-connection.txt
garcon-cli executor create --label 'Listening worker' --direction controller-connects \
  --connection-url - < ./listener-connection.txt
garcon-cli executor update <executor-id> --label 'Build worker'
garcon-cli executor wait <executor-id> --ready --timeout 60 --json
garcon-cli executor providers --json
garcon-cli executor assign-provider <executor-id> --provider existing-profile
garcon-cli executor unassign-provider <executor-id> --provider existing-profile
garcon-cli executor disable <executor-id>
garcon-cli executor enable <executor-id>
garcon-cli executor delete <executor-id>
```

執行器 ID 是 UUID；標籤不是選擇器。新標籤和重新命名必須是唯一的（忽略大小寫與前後空白字元），包括已停用的執行器在內；`Local` 是保留名稱。既有的重複標籤仍可讀取，並可重新命名。`show`、`wait` 和供應商指派也接受 `local`。供應商指派使用精確的現有設定檔 ID；它不會建立設定檔、不接受 API 金鑰，也不會變更原生登入狀態。`providers` 管理清單會顯示所有現有的設定檔及其獲指派的執行器 ID，這不同於來自 `list providers`、依執行器範圍限制的執行清單。

連入方向的建立預設會繼承控制器的公開 URL。選用的 `--advertise-url` 可提供可連線、不含密鑰的個別執行器覆寫 URL；字面字串 `{executorId}` 會在儲存前以原子操作展開，並保留任意的 Proxy 路徑與查詢字串。產生的 URL 不會被儲存。網頁監聽端上的請求可以回退到使用其經驗證的 Host 作為建議值。私人 CLI 監聽端的內部 HTTP authority 不是公開位址。轉發的 CLI 請求沒有公開的 Host：沒有明確覆寫時，建立和 `connection` 顯示兩種操作都需要控制器上有 `GARCON_PUBLIC_URL` / `--public-url`。否則它們會以設定錯誤失敗，而不會回傳一個合成的位址。對外方向的建立則接收監聽端工作程序的完整認證 URL。CLI 只印出新的 ID；已驗證的建立 API 回應則另外包含供瀏覽器導入使用的敏感連線描述。儲存設定不代表工作程序已就緒；請另外使用有時間上限的就緒等待。該等待會在其原始逾時時間內重試暫時性的讀取失敗，但遇到授權喪失、控制器變更、格式錯誤的回覆，或執行器不存在或已停用時會停止。

`update` 接受標籤或連線變更。連線編輯需要完整的 `--connection-url`、`--direction` 與明確的 `--no-tls true|false`。`--allow-unverified-tls true|false` 只適用於對外的 TLS。任何一種 TLS 停用選項都不會停用 Noise 驗證。變更使用中的執行器的連線端，或將其刪除，可能會因使用中的衝突而失敗；任何指令都不會強制停止工作。刪除會讓已儲存的參照保持「無法使用」狀態，並且不會刪除工作程序資料。

連線 URL 是機密。`connection` 會明確顯示其中一組；`--output` 會以原子操作寫入一個新的私人檔案並拒絕覆寫。`--connection-url -` 從 stdin 接受一個有大小限制的 UTF-8 URL，因此不必讓它出現在程序參數中。避免將顯示出的認證資訊記錄到代理程式對話記錄中。一般的 list/create/update 輸出會省略認證資訊。供應商指派可能會將設定檔的認證資訊揭露給目標機器後續的執行；移除指派並不會收回已揭露的金鑰。

遠端呼叫者需要一般的工作區 CLI 存取權，才能取得遮罩過敏感資訊的執行器清單；而管理操作和全域供應商指派清單則需要獨立的管理授權。在**設定 > 伺服器 > 執行器**下，透過遠端執行器的**權限**連結來變更 CLI 規則與管理授權。舊版的授權旗標只在明確的政策儲存之前、且只在私人控制器監聽端上適用。呼叫者可以重新命名它自己的執行器，但要變更該執行器的連線、停用它或刪除它，則必須使用控制器或另一個獲授權的執行器。新的工作程序不能自行引導建立授權。

變更請求不會自動重試。送出之後發生的逾時、CLI 中斷、無效回覆或伺服器錯誤，都可能代表儲存其實已經成功。明確的驗證錯誤與送出前拒絕則保留原始錯誤。重試之前，請先檢查執行器／供應商指派狀態，尤其是「建立」操作，因為每次請求都會產生新的 UUID。`--json` 只輸出一個 JSON 結果；診斷訊息則送到 stderr。Ctrl-C 會以結束代碼 130 離開，且不會宣稱已回復。離線的目標仍可透過健康的來源進行設定。

## 執行目標 {#execution-targets}

`--executor local|<uuid>` 選擇新聊天在哪裡執行。它也會限定 `list` 的各種清單（工作區範圍的提示詞和腳本除外）和 `lookup-native-session`。省略時會保留已驗證來源的預設值：透過控制器時為本機；透過其閘道時則為來源執行器。選擇執行目標需要一般的工作區 CLI 存取權，不需要管理授權。

```bash
garcon-cli executor list --json
garcon-cli list models --executor <executor-id> --agent codex --json
garcon-cli start-async --executor <executor-id> --cwd /srv/project \
  --agent codex --model <model-id> 'Review the changes'
garcon-cli --runtime executor start --executor local --cwd /srv/controller-project \
  --agent codex --model <model-id> 'Review the controller project'
garcon-cli lookup-native-session <native-session-id> --executor <executor-id>
```

`--runtime` 選擇已驗證的來源；`--executor` 絕不會改變該連線或其權限。模型／供應商的解析與聊天建立會使用同一個選定的目標。未知或無法使用的目標會直接失敗，而不會回退到另一個執行器。

跨執行器的啟動需要在目標執行器上明確的絕對路徑 `--cwd`。CLI 會原封不動地傳送它，包括 Windows 的磁碟機代號／UNC 路徑；它不會展開 `~`、不會正規化遠端路徑，也不會用 CLI 自己的檔案系統來檢查這些路徑。目標執行器會驗證它自己的檔案系統邊界。相同來源的啟動會保留本機的目錄驗證與正規化，即使明確指定了 `--executor` 也一樣。

`resume`、`resume-async`、`fork` 以及所有其他針對現有聊天的指令，都會保留聊天已儲存的執行器並拒絕 `--executor`。目標選擇不會移動聊天。

## 排程提示 {#scheduled-prompts}

`schedule` 管理的是與瀏覽器中**排程提示**相同的、由控制器擁有的定義。它透過直接連到控制器的 HTTP 或獲授權的執行器閘道運作，不需要執行器管理授權。

```sh
garcon-cli schedule list --json
garcon-cli schedule show <schedule-id> --json
garcon-cli schedule history [schedule-id] --limit 50 --json
garcon-cli schedule create --definition - --json < definition.json
garcon-cli schedule update <schedule-id> --definition - --expected-revision 7 --json < definition.json
garcon-cli schedule disable <schedule-id> --expected-revision 8 --json
garcon-cli schedule enable <schedule-id> --expected-revision 9 --json
garcon-cli schedule delete <schedule-id> --expected-revision 10 --json
```

ID 是精確的排程 UUID，不是名稱或聊天 ID。請從 `list` 或 `show` 讀取集合修訂版本；update、enable、disable 和 delete 都會明確要求提供它。建立時接受選用的 `--expected-revision`，否則會先讀取一次基準版本，再送出一次。修訂版本 0 是有效的。觸發、錯過執行的核對更新，以及不相關的編輯，也都會推進集合的修訂版本，因此發生衝突時需要重新讀取並有意識地做出新的決定，而不是自動套用到新版本（rebase）。即使是讀取操作，也可能核對並更新錯過的排程狀態。

`--definition` 接受行內 JSON，或以 `-` 表示從 CLI 所在主機的 stdin 讀取。私密的提示詞文字建議使用 stdin。兩種輸入都限制在 256 KiB 的有效 UTF-8 JSON 之內；編碼後的變更請求上限則為 512 KiB。未知的欄位會被拒絕。定義的欄位是 `name`（選用）、`schedule`、`target` 和 `prompt`。已儲存記錄的欄位，例如 `id`、`enabled`、`nextRunAt` 和 `createdAt`，不能由呼叫者提供。定義不是快照：update 只取代一筆定義，保留它的 ID、建立時間與暫停狀態，而不是取代整個集合。

現有聊天的定義（請替換範例中的聊天 ID）：

```json
{
  "name": "Daily status",
  "schedule": {
    "type": "recurring",
    "firstRunAtUtc": "2099-01-01T09:00:00.000Z",
    "intervalMinutes": 1440,
    "endAtUtc": null
  },
  "target": {
    "type": "existing-chat",
    "chatId": "1000000000000001",
    "busyBehavior": "skip"
  },
  "prompt": "Report the current status."
}
```

現有聊天的目標會使用該聊天自己的執行器與目前確認的工作目錄，絕不使用 CLI 的來源端。`busyBehavior` 為必填：`queue` 允許一般的程序本機佇列輸入，`skip` 則放棄忙碌時的那一次執行。如果佇列尾端的目標指向不同的代理程式、執行器、資料夾或執行設定，該次排程執行會失敗，且不會改變擁有權。字面／Shell 目標會擷取代理程式、擁有權世代（ownership epoch）和模型。同一聊天的編輯會保留這個保護；變更模式後請有意識地重新建立。字面的空白字元與以斜線開頭的文字會被保留，且排程輸入絕不會觸發輸入框的應用程式指令。

單次新 Shell 筆記聊天的定義（請替換專案路徑）：

```json
{
  "schedule": { "type": "once", "runAtUtc": "2099-01-01T09:00:00.000Z" },
  "target": {
    "type": "new-chat",
    "executorId": "local",
    "agentId": "shell",
    "projectPath": "/absolute/project/path",
    "model": "notes",
    "apiProviderId": null,
    "modelEndpointId": null,
    "modelProtocol": null,
    "permissionMode": "default",
    "thinkingMode": "none",
    "agentSettingsById": {
      "shell": { "ownerId": "shell", "schemaVersion": 1, "values": {} }
    },
    "tags": [],
    "preambleChoice": { "mode": "defaults" },
    "chatTitleTemplate": "Scheduled note {{current_date}}"
  },
  "prompt": "Synthetic scheduled note"
}
```

新聊天的目標要求明確指定 `executorId`，值可以是 `local` 或執行器 UUID，即使透過該執行器自己的閘道也一樣。系統不會推斷任何執行預設值。在組合其他目標之前，請先查明確切的供應商／代理程式／模型／設定值。`projectPath` 在目標主機上必須是絕對路徑，包括指定另一個執行器時。路徑會原樣傳送：不會在本機執行 `realpath`、展開 `~`，也不會由控制器解讀工作程序的路徑。建立或更新新聊天定義時，目標必須已就緒，控制器才能驗證執行模式、專案是否存在以及自動選擇規則。讀取、啟用、停用和刪除則不需要已就緒的目標；已中斷連線的閘道來源仍然無法連到控制器，且絕不會回退到本機。

時間必須是標準格式、對齊到分鐘的 UTC 字串，並以 `:00.000Z` 結尾，且首次執行至少要落在控制器的下一分鐘。重複間隔是從 1 到 5,256,000 的整數分鐘數（3,650 天）；`endAtUtc` 是包含在內的（inclusive）或為 null。更新時必須提供完整且位於未來的排程，即使是已逾期的暫停任務也一樣。不接受相對日期、cron 運算式或時區規則。新定義啟動時為已啟用狀態。暫停／刪除只影響未來的排程執行，不影響已經被認領、正在執行或已排入佇列的工作。若錯過排程時間或送出失敗，系統不會重試。定義會持久保存；佇列中的輸入則不會。

JSON 輸出是在 stdout 上的一個物件，診斷訊息在 stderr 上。list 回傳 `{revision, prompts}`；show/create/update/enable/disable 回傳 `{revision, scheduledPrompt}`；delete 回傳 `{revision, id, deleted:true}`。人類可讀的 list 輸出是表格；詳細記錄則使用 JSON，即使沒有加 `--json` 也一樣。回傳的新聊天記錄對本機會省略 `executorId`；取代的定義仍必須明確寫出 `"executorId":"local"`。History 回傳 `{revision, retention:"controller-process", capacity:200, runLog}`，最新的在最前面。`--limit` 預設為 50，接受 1 到 200。記錄只保留整個工作區最近 200 筆送出結果，並在控制器重新啟動時清空。它不是代理程式完成工作的歷程記錄。以已刪除的排程 ID 來篩選是有效的；單次排程在觸發或被錯過後就會消失。

變更只送出一次。送出後若回覆遺失、格式錯誤、過大或發生中斷，都可能代表變更已經提交。重試前請先檢查排程；新的修訂版本不是去重鍵。結束代碼為：0 代表確認成功，2 代表 CLI 輸入無效，3 代表領域／傳輸／衝突錯誤或結果不確定，130 代表遭到中斷。

現有的 API 即使是對變更操作也會回傳完整快照。大型清單可能超過閘道 8 MiB 的回覆上限：讀取會失敗，變更的結果則會變成不確定。用戶端設定的歷程記錄上限並不會縮小線路上的酬載。不提供立即執行（run-now）、調整順序、附件、片段展開或持久歷程記錄功能。頻內的 `<garcon-schedule>` 仍然是針對目前聊天的獨立建立介面，運作在相同的排程器之上；CLI 管理不會為提示詞文字加上動作包裝。已發布的工作流程排程會出現在清單和歷程記錄中，但只有已驗證的瀏覽器才能預覽、設定、更新或重新啟用它們的執行同意。從「工作流程」對話方塊為已儲存的工作流程撰寫排程的功能目前尚未提供（延後支援）。CLI 的 create 和 update 無法寫入已發布工作流程的目標。僅供瀏覽器使用的 `POST /api/v1/scheduled-prompts/workflows/update-preview` 和 `PUT /api/v1/scheduled-prompts/workflows` 路由，會以新的預覽與核准將排程移到較新的儲存版本。成功的工作流程排程歷程項目會使用 `started-workflow` 和 `workflowRunId`。

## 工單 {#tickets}

工單屬於所選的 Garcon 工作區，獨立於聊天與 Git。所有指令都使用已驗證的伺服器 API；CLI 絕不直接開啟工單資料庫，也不會啟動代理程式。

```bash
garcon-cli ticket create --title 'Preserve failed-save drafts' --cwd /path/to/worktree
garcon-cli ticket create --title 'Release checklist' --project 'September release' --priority 1
garcon-cli ticket list --ready --json
garcon-cli ticket read G-42
garcon-cli ticket update G-42 --expected-revision 1 --patch '{"status":"in-review","labels":["ui"]}'
garcon-cli ticket claim G-42 --expected-revision 2 --from-chat 1000000000000001
garcon-cli ticket comment G-42 --stdin
garcon-cli ticket history G-42 --limit 20
garcon-cli ticket close G-42 --expected-revision 3 --resolution done --comment 'Verified through the API.'
```

`project` 是任意且可編輯的字串，不是目錄存取權。建立時若省略專案，會根據 `--cwd` 或程序的目前目錄來解析。一般的 Git 工作樹會共用主要儲存庫的路徑；非 Git 環境則使用其正規化後的資料夾路徑。如果 Git 失敗或無法辨識主要簽出目錄，預設值就是正規化後的 `--cwd` 或程序目錄。明確指定 `--project` 會略過檔案系統查詢。清單預設涵蓋所有專案與未關閉的工單，而不是程序的目前目錄。若要包含已關閉的工作項目，請使用 `--include-closed` 或明確的 `--status closed`。

優先順序分別是 `0`（緊急）、`1`（高）、`2`（一般，預設）和 `3`（低）。Create 接受可重複指定的 `--label`、`--assignee chat:<id>|user:<ownerKey>|unassigned` 和 `--parent-id G-n`。使用者指派僅限於目前驗證帳號不可變的擁有者鍵（owner key），它最初是該帳號原本的使用者名稱。變更登入名稱不會改變這些選擇器。結構化的擁有者使用 `{ "kind": "user", "ownerKey": "original-name" }`；操作者的使用者名稱則只是歷史標籤。Update 接受包含標題、說明、專案、非關閉狀態、優先順序、標籤、負責人或 parentId 的 JSON 修補；清除負責人或上層請使用 JSON 的 `null`。只有 `close` 和 `reopen` 會轉入或轉出「已關閉」（Closed）狀態。

在進行欄位或工作流程變更之前，請先讀取目前的修訂版本。附加留言不需要工單修訂版本，也不會推進它。承接（claim）會以原子操作將呼叫者（或所聲明的聊天）設為負責人，並將「待處理」（Open）移至「進行中」（In progress）；放棄承接（release）只會移除該呼叫者的指派。兩者都不是存取控制鎖。`--from-chat` 會在實際的 HTTP 主體身分旁邊記錄所聲明的來源；它不能授予編輯由聊天建立之留言的權限。

代理程式的工單指令每執行一條就會在對話記錄中產生一則簡潔的通知，並在工作區中附上可點擊的工單 ID。關聯通知會同時指出兩張工單和連結種類；清單通知則會將所提供的篩選條件以字面值列出。每則通知都保留自己的來源位址，即使一則助理訊息包含多條指令也一樣。原生的 `garcon-ticket-*-result` 封包在成功時攜帶 JSON `{data, context?}`，失敗時則攜帶 `{errorCode, message, context?}`。選用的 context 只包含清單篩選條件或關聯種類／目標，因此重新載入原生歷程記錄就能重建相同的通知，而不需要複製工單說明或留言內文。

格式錯誤的工單指令會保持可見但不執行。當代理程式工單指令啟用時，Garcon 也會針對每一則受影響的助理訊息傳送一次盡力而為的 `<garcon-command-rejected>` 回覆，其中包含偵測到的錯誤與修正指引。對於 JSON 內容，請先序列化成 JSON，再對 `&`、`<` 和 `>` 做一次 XML 跳脫，外層標籤保持不變。只重試被拒絕的候選指令：同一則訊息中其他有效的指令可能已經執行過了。

工單結果與拒絕回饋會排入隱藏的伺服器控制輸入佇列，留待後續輪次處理，並會尊重佇列暫停狀態。它們絕不會引導目前的輪次：供應商可能會確認收到較晚送達的引導，但模型產生回覆時不一定會用到這項引導。兩者都不會建立使用者訊息。待處理的回饋只在程序生命週期內存在，伺服器重新啟動時就會遺失；原生重新載入會重建通知，而不會重播指令或回饋。

額外的變更指令：

```bash
garcon-cli ticket release G-42 --expected-revision 4
garcon-cli ticket reopen G-42 --expected-revision 5
garcon-cli ticket comment-edit G-42 --comment-id 33333333-3333-4333-8333-333333333333 --expected-revision 1 --body 'Updated progress.'
garcon-cli ticket comment-delete G-42 --comment-id 33333333-3333-4333-8333-333333333333 --expected-revision 2
garcon-cli ticket link G-42 --expected-revision 6 --target-id G-43 --target-revision 1 --link-kind blocks
garcon-cli ticket unlink G-42 --expected-revision 7 --target-id G-43 --target-revision 2 --link-kind blocks
```

`related` 是 `blocks` 的無方向替代選項。上層分組不代表阻擋關係。已取消的阻擋項目會保持未解決狀態，直到解除連結或之後以「已完成」（Done）關閉為止。留言的編輯與移除僅限原作者。移除會隱藏目前的留言內文，但保留活動歷程記錄中的所有先前版本；這不是徹底抹除。

讀取有數量上限。清單接受專案、狀態、優先順序、單一標籤、負責人、可承接狀態，以及標題／說明的字面查詢篩選。List/history 的數量上限預設為 50，最大為 100。使用相同的篩選條件接續讀取回傳的分頁游標：

```bash
garcon-cli ticket list --before-number 100 --expected-collection-revision 12
garcon-cli ticket read G-42 --include-description false --comment-limit 10 --before-comment-sequence 21 --expected-collection-revision 12
garcon-cli ticket history G-42 --before-sequence 300 --limit 20
```

清單／留言的分頁接續需要回傳的集合修訂版本；如果修訂版本已改變，請從第一頁重新整理。不可變的活動歷程記錄不需要修訂版本防護。`--include-description false --comment-limit 0` 只會讀取中繼資料與關聯。回應絕不會悄悄截斷撰寫的正文內容。

每項變更都會在送出**之前**，先將產生的請求 ID、預期的存放區 ID 和解析後的重試指令前綴印到 stderr。建立操作還會印出解析後的專案。如果確認結果遺失，請使用那個連線前綴搭配相同的工單操作與內容，並替換或加入印出的 `--request-id`、`--expected-store-id` 和推斷出的建立 `--project`。前綴包含設定根目錄與選定的執行環境角色，絕不會是 `auto`。請替換舊的連線選項，而不要重複附加。改用本機（Local）而不是原本的執行器來重試，屬於不同的權限來源，不會去重。伺服器會回傳原本已提交的結果，即使之後又有編輯或重新啟動也一樣。該結果只是確認該次操作；若要查詢目前的狀態請使用 `read`。在相同識別碼下搭配不同的內容會產生衝突。替換過的工單資料庫會有不同的存放區 ID，並拒絕過時的請求。CLI 絕不會自動重新提交變更，也不會為了復原而儲存 stdin 內容。

`--stdin` 用來提供建立說明、留言內文或結案留言，格式為嚴格的 UTF-8，上限 48 KiB；它與對應的行內旗標互斥。編碼後的請求必須裝進 64 KiB，因此跳脫字元很多的文字可能需要更短的內容。`--json` 只在 stdout 上輸出型別化的回應；進度與重試提示留在 stderr。人類可讀的輸出會把終端機控制序列以可見方式呈現；JSON 則保持無損，同時跳脫終端機控制字元。結束代碼 0 代表確認成功，2 代表 CLI 輸入無效，3 代表領域或傳輸失敗。被中斷的指令以 130 結束，且可能已經提交完成。

## 瀏覽器 {#browser}

`garcon-cli browser` 會操作[執行器上的瀏覽器分頁](./executor/browser.md)中所述、由執行器擁有的瀏覽器分頁。這就是代理程式使用瀏覽器的方式：任何具有 shell 工具的供應商都能呼叫它，並在自己的輪次內讀取結果。每個指令都透過直接連到控制器的 HTTP，或具有一般工作區 CLI 存取權的獲授權執行器閘道運作。

```bash
garcon-cli browser open http://localhost:5173 --json
garcon-cli browser tabs
garcon-cli browser snapshot <tab-id>
garcon-cli browser click <tab-id> e12
garcon-cli browser type <tab-id> e7 'synthetic@example.com' --submit
garcon-cli browser wait <tab-id> --text 'Signed in' --timeout-ms 15000
garcon-cli browser screenshot <tab-id> --output page.png
garcon-cli browser release <tab-id>
```

| 指令 | 作用 |
| --- | --- |
| `tabs` | 列出分頁 ID、持有者，以及任何可見對話方塊的 ID。 |
| `open [<url>]` | 開啟一個由代理程式持有的分頁並印出其分頁 ID。未指定方案的主機：若為回送位址、IP 位址或明確的連接埠，使用 `http`，其餘則使用 `https`。 |
| `close <tab-id>` | 關閉分頁；關閉一個已經不存在的分頁也算成功。 |
| `navigate <tab-id> <url>`、`back`、`forward`、`reload` | 在該分頁中導覽。 |
| `snapshot <tab-id>` | 以縮排的文字行印出無障礙樹（accessibility tree），例如 `- button "Sign in" [ref=e12]`。 |
| `click <tab-id> <ref> [--button left\|middle\|right] [--double]` | 點擊元素的中心。 |
| `hover <tab-id> <ref>` | 將指標移到元素上方。 |
| `type <tab-id> <ref> <text\|-> [--submit]` | 取代欄位的值；加上 `--submit` 時會在之後按下 Enter。 |
| `press <tab-id> <key>` | 按下按鍵，例如 `Enter`、`Tab` 或 `Control+A`。 |
| `select <tab-id> <ref> <value>...` | 依值或可見標籤選擇選項。單選下拉選單只接受恰好一個值。 |
| `scroll <tab-id> [--ref <ref>] [--dx <px>] [--dy <px>]` | 只給參照（ref）時會將該元素捲入可見範圍。給位移量（delta）時會在該元素或檢視區中心捲動，並在捲動停止後才回傳。 |
| `upload <tab-id> <ref> <path>...` | 在檔案輸入欄位設定最多 32 個檔案。 |
| `evaluate <tab-id> <expression\|->` | 在頁面中評估 JavaScript 並印出 JSON 結果。`undefined` 會印為 `undefined`，且搭配 `--json` 時有 null 的 `valueJson`；函式、符號和 `NaN` 則印出描述其內容的 JSON 字串。 |
| `wait <tab-id> [--text <text>] [--url <fragment>] [--timeout-ms <ms>]` | 等待頁面文字或 URL 片段出現，每 250 ms 輪詢一次，等待時間介於 1 到 30,000 ms 之間（預設 10,000）。 |
| `screenshot <tab-id> --output <file.png> [--force]` | 寫出檢視區的 PNG，無論檔案副檔名是什麼都一樣。 |
| `dialog <tab-id> accept\|dismiss --dialog-id <id> [--text <prompt-text>]` | 回答該分頁開啟中的 JavaScript 對話方塊。不帶 `--text` 的 `accept` 會提交提示對話方塊的預設文字；`--text` 只適用於 `prompt()` 對話方塊。 |
| `release <tab-id>` | 解除代理程式的持有狀態，讓使用者或其他代理程式可以使用該分頁。 |

每個指令都接受 `--executor local|<uuid>`。省略時，指令會使用 CLI 上下文的預設執行器：透過控制器時為本機，透過閘道時為來源執行器，絕不會回退到本機。分頁及其 ID 屬於該執行器；位於另一個執行器上的分頁需要在每個指令中同樣明確地指定 `--executor`。

CLI 永遠以代理程式的身分執行操作，即使是使用者在終端機中執行它也一樣。控制器會附上 Garcon 設定中配置的代理程式網站政策，執行器則在導覽之前和每一項動作之前，針對頁面目前的來源強制執行該政策。代理程式只能開啟 `http`、`https` 和 `about:blank` URL，而政策會針對每個網站決定存取、下載和上傳權限；預設允許存取和下載，拒絕上傳。無法透過 CLI 存取這項政策。

一個分頁可能被使用者、代理程式持有，或無人持有。代理程式開啟的分頁一開始由代理程式持有。當分頁由使用者持有時，代理程式的操作會以 `BROWSER_USER_IN_CONTROL` 失敗；此時請另開一個分頁，或請使用者讓代理程式繼續。`release` 會將分頁交還。無人觀看、由代理程式持有的分頁，在 30 分鐘沒有代理程式請求後會自動關閉。

元素參照（refs）來自分頁最新的快照。較新的快照或主框架（main-frame）導覽會清除它們，被清除的參照會以 `BROWSER_STALE_REF` 失敗：此時請擷取新快照並使用新的參照。快照上限為 20,000 個字元，評估結果上限為 64 KiB；發生截斷時會在 stderr 上回報。當 JavaScript 對話方塊開啟時，頁面操作會一直失敗，直到用 `dialog` 指令回答它為止。沒有任何指令會等待對話方塊出現；請輪詢 `tabs --json` 並讀取分頁的 `dialogId`。將那個精確的值傳給 `dialog --dialog-id`；來自先前對話方塊的 ID 無法回答取代它的新對話方塊。ID 為 null 代表代理程式目前看不到任何對話方塊。當分頁由使用者持有，或執行器無法同時確認目前文件與對話方塊來源的存取權時，控制器會隱藏該 ID。被允許的 `about:blank` 頁面仍然可能有一個可見的 ID。

每個執行器最多持有八個瀏覽器分頁，彈出式視窗（popup）也計入這個上限。頁面開啟超過上限的彈出視窗會立即被關閉，儘管頁面的 `window.open` 仍會回傳一個 window 物件；如果找不到彈出視窗，請先關閉一個分頁再重複該動作。

控制器會將每一筆 CLI 分頁記錄（包括 `release`）限制為只有 `tabId`、`holder` 和 `dialogId` 三個欄位。無論網站存取權如何，它都會省略 URL、標題、對話方塊內容和下載項目。純文字輸出會顯示這些 ID 與持有者；`snapshot` 和 `evaluate` 則會附加它們各自的結果。`--json` 則改為印出控制器的型別化回應。截圖的 JSON 會回報寫入的路徑、尺寸大小與位元組數，而不是圖片本身。負的捲動位移量請寫成 `--dy=-600`。

`type -` 和 `evaluate -` 會從 CLI 所在主機的 stdin 最多讀取 64 KiB 的 UTF-8；對於要輸入的文字，會移除尾端的一個換行符號。上傳路徑指的是該分頁所在執行器上的檔案。當分頁與 CLI 在同一個執行器上時，相對路徑會相對於目前目錄解析；對於另一個執行器，路徑必須是絕對路徑並會原樣傳送。`screenshot --output` 會在 CLI 執行的地方以原子操作寫入一個私人 PNG 檔案；除非提供 `--force`，否則拒絕已存在的路徑，且一律拒絕寫到目錄路徑。寫入失敗時會回報作業系統給出的原因，例如上層目錄不存在。

動作只送出一次，絕不自動重試。送出後若發生逾時、回覆遺失、中斷或伺服器錯誤，可能代表該動作已經執行；CLI 會說明這一點並讓分頁保持原狀。`BROWSER_ACTION_PARTIAL`（HTTP 422）同樣代表頁面可能已經改變，例如輸入文字成功但提交失敗。重試之前，請先用 `snapshot` 檢查分頁狀態。已確認的拒絕（例如參照過時或使用者正在控制中）會保留其原始錯誤。結束代碼遵循[非同步送達與引導](#asynchronous-delivery-and-steering)中的表格：輸入無效為 `2`，瀏覽器、傳輸與結果不確定為 `3`，遭到中斷為 `130`。

## 啟動與繼續 {#start-and-resume}

人類可讀的中繼資料、對話記錄顯示與診斷訊息會將終端機控制字元以可見方式呈現。JSON 和匯出的文件則保持無損。當 stdout 是終端機時，助理的最終回覆會跳脫控制字元；透過管線傳遞的最終回覆則保留原始文字。

啟動一個可見的聊天並等待它被接受的輪次：

```bash
garcon-cli \
  --runtime controller \
  start \
  --cwd /path/to/project \
  --agent codex \
  --model gpt-5.4 \
  --permissions acceptEdits \
  --reasoning-effort high \
  --title "Implement validation" \
  --tag implement \
  "Implement the validation and run its focused tests."
```

在純文字模式下，start 和 resume 會在開始等待前先印出已接受的控制代碼：

```text
chat id: 1785337200123456
turn id: 7fc16cb7-53e0-4c10-a4a4-cd85900eb548
```

繼續相同的代理程式工作階段而不重複其已儲存的選擇：

```bash
garcon-cli --runtime controller resume 1785337200123456 \
  "Address the review findings."
```

啟動聊天而不等待其輪次完成：

```bash
garcon-cli --runtime controller start-async \
  --cwd /path/to/project \
  --agent codex \
  --model gpt-5.4 \
  "Investigate the failing release check."
```

`start-async` 會印出已接受的聊天 ID 和輪次 ID，然後立即返回。`--json` 會輸出一個帶版本號的封包，其中包含精確的回條、委派上層、衍生關係、伺服器執行個體、工作區，以及標題更新結果。若要等待特定輪次完成，請將該輪次 ID 搭配 `wait` 使用。

同步的 `start --json` 和 `resume --json` 會將一份帶版本號的文件緩衝到輪次完成為止。它們沿用對應的非同步接受欄位，並加上 `turnReceipt`；`resume` 還會回報其標題更新結果。失敗、被中斷和輸出無法取得的回條，仍然會在 CLI 回傳與純文字模式相同的非零結束狀態之前印出。

如果在接受請求之後，輪詢在同一個控制器上失敗，同步的 `start`、`resume` 和帶提示詞的 `fork` 會在 stderr 上回報已接受的 `chatId` 和 `turnId`。此時 JSON stdout 保持空白。中斷與控制器重新啟動會有各自的診斷訊息。執行可能仍在繼續。在重新提交之前，請先在 Garcon 中檢查該特定的輪次，或使用帶有回條讀取權限的 `wait <chat-id> --turn <turn-id> --json`。

若要立即取得控制代碼，請使用 `start-async --json` 或 `resume-async --json`，然後再使用 `wait --json`。請先閱讀[繼續聊天的權限規則](#asynchronous-delivery-and-steering)。改用非同步繼續可能會啟用繼承來的略過權限。

透過 CLI 建立的新聊天會帶有 `cli` 標籤。加上可重複指定的標籤，例如 `--tag review --tag delegated`。`--title` 用來設定聊天標題。

新的聊天標題寫入在去除前後空白後限制為 4 KiB 的 UTF-8，包括重新命名與 `--title`。已儲存的過大標題會保留到你明確將標題改為符合長度限制的名稱為止；在修正之前，仍可能導致閘道讀取超過大小限制。由分叉產生的標題會為其數字後綴預留空間。自動產生的標題則保留較嚴格的 120 個字元上限。

當新聊天是從現有聊天委派而來時（例如一個代理程式啟動另一個代理程式進行審查），請使用 `--parent <chat-id>`。Garcon 會在 `parentChatId` 中記錄委派的上層聊天，並在側邊欄中將子聊天巢狀顯示於其下。上層聊天必須存在於同一個工作區中。宣告上層聊天不會複製對話記錄內容、不會繼承執行設定，也不會讓兩個聊天中的任何一方等待另一方。`--parent` 只能在建立時使用，不能搭配 `resume`。之後要修改委派關係請使用 `set-parent`。

當控制器回報文字或腳本錯誤時，`garcon-cli list prompts` 和 `garcon-cli list scripts` 會將該項目標記為 `unavailable`。即使搭配 `--json`，清單也不包含文字和 Python 原始碼。在將它選入新聊天之前，請先修復該檔案或儲存一份替代內容。

對於 `start` 和 `start-async`，同時省略 `--preamble` 和 `--no-preamble` 時，伺服器會根據新聊天的專案、代理程式和標籤自動選擇項目。委派的聊天不會繼承上層聊天的標籤或選擇。

若要明確選擇「不使用提示詞或腳本」，請使用 `--no-preamble`。或者，針對文字或預設的腳本群組重複指定 `--preamble <alias|uuid>`，或針對具名的腳本群組使用 `--preamble <alias|uuid>:<group>`。例如，`--preamble 11111111-1111-4111-8111-111111111111:member` 會選取已安裝檔案的 `member` 群組。順序很重要。每個項目只能選擇一次，可使用別名或小寫 UUID v4。群組名稱必須符合 `[a-z][a-z0-9_]{0,63}`。預設群組請省略後綴，因為 `:default` 是無效的。繼續聊天時會保留該聊天現有的選擇。

`garcon-cli show <alias|uuid>` 顯示已儲存的提示詞或腳本。展開提示詞時，使用 `--expand` 套用預設引數，或用 `--arguments <text>` 指定引數。可用 `--chat <id>` 或 `--cwd <path>` 提供上下文。腳本不支援這些選項。

```bash
garcon-cli \
  --runtime controller \
  start \
  --cwd /path/to/project \
  --parent 1785337200123456 \
  --agent claude \
  --model claude-sonnet-4-5 \
  --tag review \
  "Review the parent chat's implementation."
```

CLI 支援具備寫入能力的委派，不會強制使用計畫模式。權限與推理值會使用所選代理程式的即時清單。單獨一個 `-` 提示詞會從 stdin 讀取 UTF-8 內容。如果提示詞以類似選項的 token 開頭，請在它前面加上 `--`。以指令字詞開頭的提示詞，放在 `start`、`start-async` 或 `resume` 之後不會有歧義。

對於長時間的任務，在 Codex 的推理強度選單中選擇**持續**，或使用 `--agent codex --model gpt-6.3-astra --reasoning-effort persistent`。這會給 Codex 單一輪次更多時間，也可能使用更多 tokens。它不會排定新的輪次或重新啟動被中斷的工作。在將現有聊天切換到不同模型之前，請先選擇**預設**（`--reasoning-effort none`）或其他推理強度。

對於 `start`、`start-async`，以及交接到另一個代理程式的 `resume`，省略 `--reasoning-effort` 時，若已儲存的推理強度與所選模型相容就會保留它。已儲存的「持續」（Persistent）推理強度在 GPT-6.3-Astra 以外的模型上會回退為 `none`。明確要求但不相容的推理強度會被拒絕，而不是被取代。

中斷終端機只會讓 CLI 脫離連線，不會停止 Garcon 中的工作。

## 分叉聊天 {#fork-chats}

在來源聊天目前的對話記錄水位標記（watermark）處建立整個聊天的分叉：

```bash
garcon-cli --runtime controller fork 1785337200123456
```

加上提示詞可以原子操作地建立分叉並啟動它的第一個輪次。這是伺服器端的單一操作，不是「先分叉，再另外申請一次繼續」：

```bash
garcon-cli --runtime controller fork 1785337200123456 \
  "Continue the investigation in a separate chat."

garcon-cli --runtime controller fork-async 1785337200123456 \
  --json "Run the independent review."
```

單獨的 `fork` 會在建立完成後立即回傳。帶提示詞的 `fork` 會等待新輪次完成，而 `fork-async` 則立即回傳已接受的分叉與輪次識別碼。單獨的 `-` 訊息會從 stdin 讀取內容。每種形式都接受 `--json`；同步的帶提示詞 JSON 會在 `fork-async` 輸出的相同接受欄位中加入 `turnReceipt`。

當供應商無法產生一個已穩定的原生分叉時，分叉會採取安全失敗（fail closed）而拒絕執行。只有當你可以接受「凍結的 Garcon 帳本分叉」作為備案時，才傳入 `--allow-handoff-fork`。這個備案會保留與供應商無關的對話記錄，但會開始一個全新的原生工作階段。此 CLI 指令不提供「在指定訊息處分叉」（fork-at-message）功能。

在控制器和執行器兩種執行環境下，帶提示詞的 `fork` 和 `fork-async` 都會繼承來源聊天已儲存的執行設定，包括其權限模式。`--allow-handoff-fork` 只授權歷程記錄的備援方案。

帶提示詞的分叉使用指令帳本，並在傳輸失敗但結果不明時，安全地重試同一筆相關聯的相同請求。單獨的分叉（不帶提示詞）送出時不帶請求識別碼，因此不會自動重試；遇到結果不確定的失敗時，錯誤訊息會指出產生的目標聊天 ID 供你先檢查。

## 探索精確的選項值 {#discover-exact-selections}

對於 [Shell 指令聊天](./shell.md)，`list models --agent shell` 會列出 shell 執行變體，而 `--model sh|bash|zsh|fish` 則選擇其中一種。不需要供應商、端點、權限或推理選項。啟動或繼續聊天時，指令原文會保留，stdout 只會當作文字回傳。指令成功但沒有輸出時，回傳的內容為空。

代理程式清單項目和 `list agents --json` 一律包含 `executionPolicy`（`conversation` 或 `literal`）和 `selectionLabel`。`list models --json` 也包含該標籤；純文字清單則用它作為選擇欄的標題。不完整的執行中繼資料會被拒絕，而不會被假設為對話型。

請向執行中的伺服器查詢，而不要猜測供應商、模型、權限或推理強度的值：

```bash
garcon-cli list agents
garcon-cli list providers --agent codex
garcon-cli list endpoints --provider local-openai --agent codex
garcon-cli list models --agent codex --provider local-openai
garcon-cli list permissions --agent codex
garcon-cli list reasoning-efforts --agent codex
```

清單類指令會印出精簡表格，並接受 `--json` 供指令稿和代理程式使用。

`--provider` 接受已設定的供應商 ID，或其大小寫完全相符的精確顯示名稱。含有空格的名稱請加上引號。ID 優先於名稱。如果多個供應商使用相同名稱，請改用 ID；代理程式、模型與端點篩選條件無法用來消除供應商名稱的歧義。這適用於清單查詢、啟動與繼續時的模型覆寫。解析後的路由與已儲存的聊天設定一律使用標準 ID。重新命名供應商只會改變未來指令可用來選擇的名稱，而不會改變現有的聊天。

## 依原生工作階段查詢 {#lookup-by-native-session}

透過已驗證的伺服器解析代理程式目前的原生工作階段綁定：

```bash
garcon-cli lookup-native-session session-123
garcon-cli lookup-native-session session-123 --agent codex
```

查詢會在選定的執行器上搜尋目前的綁定。選用的 `--agent` 篩選器使用精確的代理程式 ID。如果控制器知道該執行器已安裝的代理程式清單，不在該清單中的 ID 會以不支援為由被拒絕。沒有清單時，篩選條件仍然適用於已儲存的綁定。執行器不一定要線上。恰好一筆相符時，只會印出 16 位數的 Garcon 聊天 ID 和一個換行符號。沒有相符項目或有多筆相符項目時，會以失敗結束且不向 stdout 寫入任何內容。歷史上的、已被取代的、已交接的、已清除的和已刪除的綁定都不會被搜尋。

## 訊息呈現方式 {#message-presentation}

Start、resume 和 `resume-async` 的訊息可以用 `--message-title` 和 `--message-style info|notice|error|custom` 加上視覺化的標頭。只給標題時預設使用 `notice`。自訂樣式使用 `--color <light[,dark]>`。

呈現方式會讓這則訊息在 Garcon 中有別於一般的使用者訊息，且不會包含在傳給代理程式的提示詞中。`--collapsible` 會讓訊息內文一開始處於收合狀態。

```bash
garcon-cli --runtime controller resume 1785337200123456 \
  --message-title "Deployment constraint" \
  --color 0ea5e9,7dd3fc \
  --collapsible \
  "Do not deploy until the migration checksum matches."
```

重新啟動、重播、分享與凍結的分叉都會保留 CLI 的呈現設定。明確的原生歷程記錄重新載入與供應商原生的分叉區段則可能會遺失這些呈現設定。

## 搜尋與聊天記錄 {#search-and-chat-history}

列出一頁有數量上限的聊天中繼資料，可選擇搭配側邊欄的聊天篩選運算子。控制器負責篩選清單並進行分頁。在端點探索之後，每個 `chats`、`search` 或 `read` 指令都會在任一 CLI 監聽端上發出一個型別化的請求。用戶端不會預先抓取聊天清單，也不會一頁頁地拉取對話記錄。

聊天與搜尋摘要都包含明確的 `executorId`（舊版的本機綁定則為 `local`）。人類可讀的清單、搜尋結果與狀態會將執行器與專案路徑分開顯示，因為相同的路徑可能指到不同的主機。

```bash
garcon-cli --runtime controller chats --json
garcon-cli --runtime controller chats \
  --filter 'project:/garcon tag:cli is:!archived' \
  --limit 50 --offset 0
```

支援的中繼資料運算子有 `title:`、`tag:`、`agent:`、`model:`、`project:`、精確的 `id:`、直接委派的 `parent:`、直接衍生關係的 `source:`、`created-before:`、`created-after:`、`updated-before:`、`updated-after:`、`status:active|unread` 和 `is:pinned|normal|archived`。使用 `is:!pinned`、`is:!normal` 或 `is:!archived` 可排除該排序群組。在同一子句中以直線（pipe）分隔的識別碼值代表「或」的替代選項，而重複出現的識別碼子句之間則以「且」（AND）結合。重複的標題與標籤群組之間同樣以「且」結合；代理程式、模型與專案值則會累積為替代選項。不帶運算子的詞語之間以「且」結合，並比對聊天標題、專案路徑與標籤；第一則與最後一則預覽只有在呼叫者也擁有對話記錄存取權時才會納入比對。沒有該存取權時，中繼資料投影也會省略從第一則訊息推導出的標題。`chats` 依有效活動時間遞減排序，並以聊天 ID 作為穩定的同分決勝依據。側邊欄的 `workflow:` 運算子是在瀏覽器中篩選工作流程執行的，`chats --filter` 則會把它當作一個普通的詞語來處理。

`parent:<chat-id>` 列出直接的委派子聊天；`source:<chat-id>` 列出由該來源建立的分叉與交接接續對話。兩者都不會向上追蹤祖先。即使兩個篩選條件指定的 ID 不同，同一個聊天也可能同時符合兩者。JSON 摘要會分開公開 `parentChatId` 與不可變的 `lineage`，而不提供 `parentRelation`。

只含日期的篩選值代表 `00:00:00.000Z`。日期時間必須符合 RFC3339，帶有明確的 `Z` 或數字時區偏移，且最多精確到毫秒。`before` 與 `after` 的比較都是嚴格不等（strict）。`created-*` 使用聊天的建立時間；`updated-*` 則使用對話記錄／清單的最後活動時間。重新命名、標記、釘選與封存變更不會推進這個活動時間欄位。

搜尋正規化後的對話記錄內容，並將每個符合項目連結到聊天中繼資料：

```bash
garcon-cli --runtime controller transcript-search enable
garcon-cli --runtime controller transcript-search rebuild --json
garcon-cli --runtime controller transcript-search status --json
garcon-cli --runtime controller search '"version bump"' \
  --filter 'project:/garcon agent:codex' \
  --sort relevance --limit 20 --offset 0 --snippets 20 --role user --json
```

`--snippets` 接受每個聊天 1 到 20 筆結果（預設 3）。`--role` 在抽樣符合的訊息之前先選擇角色，可選 `user`、`assistant`、`tool` 或 `system`。新的搜尋資料庫從建立之初就包含涵蓋作者欄位的索引。沒有該索引的既有資料庫仍能正常開啟，作者篩選會先使用逐一比對的備援方式，直到衍生索引重建完成為止；不會有背景建置工作延遲新的寫入。每個詞彙的候選項目達到 12,000 筆時，備援方式會回報 `resultsTruncated`。當較舊版本需要先前的結構描述（schema）時，降版會自動捨棄衍生搜尋資料庫並重新為對話記錄建立索引。

對話記錄搜尋預設為停用，必須透過 `transcript-search enable|disable` 明確啟用或停用。當搜尋處於啟用狀態時，`transcript-search rebuild` 會刪除並重新建立衍生索引，然後開始一次完整的重新同步。`transcript-search status` 會回報索引階段、聊天涵蓋範圍、佇列中與執行中的索引工作、積壓量與重新同步進度、最後一筆錯誤代碼，以及查詢准入／執行／總延遲的統計資料。JSON 狀態輸出就是經過驗證的伺服器狀態文件。

對於一般的字詞，搜尋屬於詞彙比對（lexical）。加了引號的字詞詞組要求這些字詞在同一筆已索引的項目中彼此相鄰。包含標點符號的詞彙（例如 `#731`、`ABC-123`、`file_name` 或 `/workspace/src/index.ts`），則改為依其字面的拼寫方式比對，不區分大小寫，保留標點符號，且不做詞首前綴展開。識別字的詞邊界是精確的：`#731` 不會比對到 `731` 或 `#7310`。將識別字加上引號會保留相同的字面比對行為；含標點符號的引號詞組也會保留這些標點符號。空白字元會被正規化為空格。散文中的標點符號同樣有意義：`TypeError:` 要求包含冒號，而且直引號（'）與彎引號（’）是不同的字元。字面拼寫不會摺疊重音符號，也不會合併組合式／分解式的 Unicode 形式。不區分大小寫的比對保留索引現有的 Unicode 分詞器與大小寫摺疊限制；某些較新的 Unicode 大小寫字母對在索引中並不等同。它的分詞器也會把某些較新的符號和私人使用區的字元視為詞字元。如果某個識別字後面緊接著這類字元之一，就可能無法單獨搜尋到它，即使那個字元看起來像標點符號或 emoji 也一樣。字面查詢保留精確的 FTS 候選項目，而不使用寬泛的前綴候選項目。沒有萬用字元語法：`*` 只是字面的標點符號。前綴比對會顯示為 `prefix("word")`，它並不是查詢語法。含有撇號的詞組請使用雙引號；單引號用來界定詞組，且裡面不能再包含撇號。引號外的空白字元（包括 Unicode 空白）用來分隔詞彙。緊接在 `:` 後面的左引號會留在同一個詞彙中，例如 `key:"value"`。其他的雙引號會開始一個獨立的詞組，而右引號則結束其詞彙：因此 `class="banner"` 和 `"type":"tool_use"` 會被編譯成獨立的詞彙。若要要求某段完整片段在一個項目中以字面拼寫出現，請用單引號包住整段片段，例如 `'class="banner"'` 或 `'"type":"tool_use"'`。詞彙在聊天層級以「且」（AND）結合，而且可以出現在不同的訊息中；一般不加引號、長度至少三個碼位（code point）的字詞會使用前綴比對。純文字結果會顯示解讀後的查詢、將聊天活動時間與摘要時間戳記分開標示，並印出一條精確的後續 `read` 指令，其中帶有已解析的工作區、設定目錄、選用的伺服器斷言，以及保留符合錨點所需的任何類別包含參數。摘要的時間戳記回答的是該則符合訊息何時寫下；依活動排序並不會按提及時間排列訊息。

中繼資料篩選發生在排序之前，並限制伺服器的候選集合。空白篩選條件會搜尋所有允許的候選項目。選出超過 10,000 個聊天的篩選條件會被拒絕，而不會被拆分成多次獨立排名的搜尋。

搜尋結果是分頁的。只根據 `page.hasMore` 和 `page.nextOffset` 翻頁；回傳的結果陣列較短並不能證明分頁已經結束。在聊天持續變更時，以位移量（offset）分頁並非快照，因此呼叫者應該對聊天 ID 去重，並比較各頁之間的總數。對於長時間的清點列舉，`--sort created` 是最不容易變動的排序方式。

涵蓋範圍的診斷訊息會寫到 stderr。處於待處理、失敗、未索引或不支援狀態的聊天，代表結果無法證明某事不存在。失敗的涵蓋項目最多包含 20 筆型別化的聊天詳情，內容包括受影響的聊天 ID、失敗階段、錯誤代碼、索引邊界（若有提供）與復原分類；若失敗項目超過 20 筆，系統會回報省略的筆數，以便計算總數。同樣地，`resultsTruncated` 有兩個不同的成因：某個詞彙因列數上限或共用的 3.5 秒掃描預算而停止；或者是在收集摘要期間達到了 4.5 秒的截止期限。找不到符合項目不能證明任何事，而 `page.total` 只是一個下限。即使每個詞彙都跑完了，摘要也可能缺失。但每一筆回傳的聊天仍然都符合所有詞彙。在下達「沒有結果」的結論之前，請改用較罕見的字詞，或針對單一聊天搜尋。字面驗證使用相同的限定範圍 FTS 候選抽樣，因此僅有標點符號差異的比對也不會跳脫抽樣上限。工具輸入與結果在建立索引時有大小限制，所以找不到路徑比對不能證明該路徑從未被使用過。如果在選定索引頁之後，某個對話記錄檢視發生變更，回應會回報移除了多少筆過時的符合項目。只要該計數大於零，CLI 就會發出警告（包括頁面只部分保留的情況），呼叫者應該重新執行搜尋。`page.hasMore` 和 `page.nextOffset` 始終是權威依據。搜尋被停用時，會以錯誤結束並給出精確的啟用指令指引。忙碌、逾時與索引無法使用狀態則屬於可重試的運作型失敗。無效的搜尋查詢則以引數錯誤結束。

在鎖定對話記錄檢視的同時，讀取搜尋序數周圍有範圍限制的上下文：

```bash
garcon-cli --runtime controller read 1785337200123456 84 \
  -B 5 -A 5 --transcript-view-id view-1

garcon-cli --runtime controller read 1785337200123456 84 \
  --before-context 3 --after-context 8 --include tools --json
```

`-B` 和 `-A` 計算的是經過篩選後顯示的項目數。預設情況下，`read` 會保留對話的主幹：使用者訊息、助理訊息、助理的進度更新、壓縮摘要，以及繼承隔離（carryover-quarantine）通知。助理進度更新（`assistant-progress`）是助理在輪次期間寫給使用者的一段精簡筆記。供應商是以縮短的形式回傳它的，因此引用時既不要當作逐字輸出，也不要當作指令。選用的 `--include` 類別可以重複指定或用逗號分隔：

- `tool-calls`
- `tool-results`
- `reasoning`
- `permissions`
- `diagnostics`
- `handoffs`
- `tools`（兩種工具類別的簡寫）

工具項目需要明確選擇才會包含，因為它們可能耗盡整個有範圍限制的上下文視窗；但它們往往是指令、檔案路徑與錯誤的關鍵證據。如果連錨點本身都被排除了，`read` 會失敗並指出所需的類別。提供對話記錄檢視 ID 可以防止已變更或已分叉的對話記錄回傳不相符的上下文；若檢視已過時，請重新執行搜尋。

Garcon Script 請求是 `tool-calls` 項目，而指令稿結果以及子聊天或監看更新則是 `tool-results` 項目。被排除的錨點會指出所需的類別，例如 `--include tool-calls` 或 `--include tool-results`。`tools` 則包含兩者。CLI 讀取結果會遮罩指令稿的原始碼，並省略來源執行器 ID。該指令是唯讀的，絕不會執行已儲存的指令稿程式碼。

純文字的 read 輸出會遮罩資料 URL（data URL），並將每個顯示的項目截斷至 4,000 個字元。`read --json` 會在該限定範圍的視窗內保留完整的正規化值，而且當這些類別被包含進來時，可能會暴露敏感的工具輸入或結果。錨點本身是必須存在的；當周圍的上下文達到伺服器的位元組或掃描上限時，stderr 會回報截斷。若要取得完整保存用的對話記錄，請使用 `export`。

## 等待與狀態 {#wait-and-status}

重新連接一個已接受的輪次而不重新提交其提示詞：

```bash
garcon-cli --runtime controller wait 1785337200123456 \
  --turn 7fc16cb7-53e0-4c10-a4a4-cd85900eb548
```

`wait --json` 會印出一份輪次結束後的回條。可用的輸出包含一個 `text` 值：由整合選出的完整助理最終回覆，包含它的所有文字部分，不含先前的評論說明。同步的 `start`、`resume`、帶提示詞的 `fork`，以及純文字的 `wait` 都使用相同的這份結果。明確空白的最終回覆會以成功結束但不帶答案文字；成功但無法辨識最終回覆的輪次則會回報 `no-final-response` 並以非零代碼結束。失敗和被中斷的輪次絕不會把部分的評論當作答案回傳。回條屬於正在執行的伺服器程序，即使在重新啟動或保留資料被逐出後對話記錄仍然可用，回條也可能已經過期或被逐出。

當沒有可用的保留輪次控制代碼時，請檢查目前的聊天層級進度：

```bash
garcon-cli --runtime controller status 1785337200123456
garcon-cli --runtime controller status 1785337200123456 \
  --messages 20 --json
```

`status` 會回報處理狀態、執行控制項、待處理的輸入、待處理的權限要求，以及預設 10 則最近的正規化對話記錄訊息。純文字的權限列會包含確切的要求識別碼（occurrence）、執行與伺服器執行個體的防護資訊，以及用 shell 安全格式寫好的「允許」和「拒絕」指令（僅限該要求支援布林決定的情況）。結構化列則會依照其問題支援的方式，針對選項選擇或自由文字提供型別化的回答範本，而不是給出「允許」指令。即使指定了 `--messages 0` 或對話記錄無法使用，這些權限列仍然會顯示。`--messages` 接受 0 到 200；設為零會略過對話記錄載入。JSON 是穩定的機器可讀介面；純文字則會遮罩圖片內容並截斷長訊息。

當供應商提供解釋時，status 會包含 `permission reason:`；瀏覽器的權限卡片與對話記錄也會保留它。對於 Claude Code，Garcon 在 `bypassPermissions` 和 `manualBypass` 兩種模式下都會自動核准個別的工具要求。`AskUserQuestion` 在兩種模式下都保持互動式（需由人回答）。

status 是一次性的、非交易性的觀察結果。若要等待特定輪次完成，請使用 `wait`，並指定伺服器接受請求時回傳的聊天 ID 和輪次 ID。

使用 status 顯示的所有防護欄位來提交一項精確的待處理權限決定：

```bash
garcon-cli --runtime controller permission-decision 1785337200123456 \
  permission-occurrence-id allow \
  --run run-id --server-instance server-instance-id --json
```

使用 `status` 顯示的精確 ID 來回答結構化問題：

```bash
garcon-cli --runtime controller permission-answer 1785337200123456 \
  permission-occurrence-id \
  --answers '[{"questionId":"question-id","selectedOptionIds":["option-id"]}]' \
  --run run-id --server-instance server-instance-id --json
```

`--answers` 是一個 JSON 陣列，每個被回答的問題佔一個項目。每個項目都有一個唯一的 `questionId`，以及一個包含唯一選項 ID 的 `selectedOptionIds` 陣列。使用 `permission-decision ... deny` 可以略過或拒絕該要求。對於沒有選項也沒有自由文字的問題，請使用 `selectedOptionIds: []`。純粹的 `permission-decision ... allow` 不是對問題的回答：它會回傳驗證錯誤（結束代碼 2），並讓該問題保持待處理狀態，留給 `permission-answer` 處理。

帶有 `allowFreeText: true` 的問題也接受像 `{"questionId":"QUESTION_ID","selectedOptionIds":[],"text":"Custom answer"}` 這樣的回答。除非該問題同時具有 `allowNotes: true`，否則 `text` 會取代選項選擇。另外，帶有 `allowNotes: true` 的問題接受「選取的選項加備註」，例如 `{"questionId":"QUESTION_ID","selectedOptionIds":["OPTION_ID"],"text":"Only for tests"}`。文字與備註都必須非空白，且每個回答以 UTF-8 計算最多 16 KiB。對於不帶備註的選項回答，請省略 `text`。每個待處理的問題都必須恰好有一個對應的回答。同一份酬載在控制器和執行器 CLI 閘道上都能使用，但受閘道總請求大小限制約束。機密輸入的遮罩只是畫面呈現上的效果：已提交的答案仍然是對話歷程記錄的一部分。

該指令絕不會抓取或替換成最新的要求。它的確定性冪等（idempotency）識別碼會綁定伺服器執行個體、聊天、執行與該次要求（occurrence），而完整的酬載也同時綁定了決定內容。重複送出相同的決定會重播其已保留的結果；試圖提交相反的決定則會產生衝突，而不會去回答一個較新的要求。舊的控制項在重新啟動後會採取安全失敗（拒絕執行）。在該指令記錄仍被保留期間，重播與衝突保護持續有效。在發生結果不確定的供應商故障、且之後記錄被逐出之後，就不再保證有重試保護；在做出下一次決定前，請先檢視即時的權限狀態。供應商確認失敗會回報為結果不確定，並且在該記錄仍被保留期間不會自動重新送達。執行器從未收到的決定（例如它正在重新連線時送出的決定）會回報為未送達，並讓該要求保持待處理狀態；等執行器準備就緒後重複一次相同的指令即可將其送達。

## 聊天中繼資料 {#chat-metadata}

聊天清單與聊天快照 API 的摘要包含可為 null 的 `activityStatus`：`working`、`complete`、`error` 或 `pending-user-action`。控制器和執行器 CLI 閘道會回傳相同的狀態；這不會改變 CLI 的語法。

聊天快照可能包含每個佇列輪次所屬的代理程式與執行器。這些未來輪次的擁有者不會改變 CLI 指令所使用的目前持久擁有者。

將生命週期與中繼資料設定為明確想要的目標值：

```bash
garcon-cli archive 1785337200123456
garcon-cli unarchive 1785337200123456
garcon-cli pin 1785337200123456
garcon-cli unpin 1785337200123456
garcon-cli rename 1785337200123456 "Review complete"
garcon-cli set-tags 1785337200123456 --tag review --tag complete
garcon-cli set-tags 1785337200123456 --clear
garcon-cli set-parent 1785337200123456 1785337200123457
garcon-cli set-parent 1785337200123456 --clear
```

這些指令是「設定目標狀態」的指令，而不是切換（toggle）路由的包裝器。重複執行同一條指令會收斂到相同結果，不會重新排序，也不會再發出另一個變更。釘選與封存是互斥的排序群組。`set-tags` 會取代完整的正規化標籤集合，包括 `cli` 標籤在內；`--clear` 則是明確的空集合。每個指令都支援 `--json`，並會回報權威狀態是否有改變。並行的中繼資料寫入者採用最後寫入者勝出（last-writer-wins）語意。遺失或格式錯誤的變更確認，以及不確定的伺服器錯誤，都會回報為結果不確定，而不是證明請求從未送達。重試之前請先檢查目前的值；中繼資料與搜尋維護的變更不會自動重試。結構化的驗證與送出前拒絕仍然是明確確定的結果。CLI 會先用 `GET chats/tags` 核對先前結果不明的標籤儲存狀態，然後再使用原子設定目標集合的 `PUT chats/tags`。瀏覽器的 `PATCH chats/tags` 則保留其「比較後再設定」（compare-and-set）基準。此轉發 API 變更需要一起升級控制器與工作程序（執行器通訊協定修訂版本 12）。

`set-parent` 以精確的聊天 ID 設定、替換或清除委派的上層聊天。分叉與交接接續對話可以被指派上層，而不會改變其衍生關係。兩個聊天都可以是執行中、已封存，或位於不同的執行器上；目標執行器是否就緒並不影響。系統會拒絕將聊天設為自己的上層，也不允許循環委派；衍生關係（lineage）不參與這項檢查。上層聊天的代理程式會獲得未來對該聊天進行委派繼續、停止和移除指令的資格；舊的上層聊天則失去該資格。已經獲准執行的工作及其結果接收者維持不變。設定上層聊天不會執行工作、不會複製上下文，也不會訂閱完成通知。已開啟的網頁應用程式會自動重新整理巢狀結構和上層篩選器。聊天地圖只顯示不可變的分叉／交接衍生關係，因此設定委派上層不會改變它的拓撲結構。

一般的分叉與 `/handoff` 接續對話在啟動時都沒有委派上層。代理程式指令中帶有 `fork="true"` 的啟動則會明確記錄其委派上層與被複製來源的水位標記。僅有衍生關係不會授予任何委派的控制權。

瀏覽器與 CLI 的上層編輯採用最後寫入者勝出語意。一次結果不確定的儲存可能已經改變了即時的關係與委派權限。在明確重試之前，請先檢視聊天清單；下一次的 `PUT chats/parent` 會先核對尚未確認的儲存結果，再套用其想要的目標值。系統不提供自動重試或獨立的復原端點。上層被刪除時仍然不會連帶刪除下層。執行器通訊協定修訂版本 45 在轉發的聊天酬載中將委派與衍生關係分開；請一起升級控制器、工作程序、瀏覽器與 CLI。CLI 自動化封包使用結構描述版本 2。工作區遷移 10 會將登錄檔結構描述從 5 轉換為 6，而不會改寫對話記錄。舊版的委派記錄會保留其上層，但無法復原未記錄的快照衍生關係。此次升級與舊版二進位檔不相容。

## 匯出 {#export}

在單一鎖定的帳本水位標記上，將完整的對話記錄匯出為 Markdown 或 XML：

```bash
garcon-cli --runtime controller export 1785337200123456
garcon-cli --runtime controller export 1785337200123456 \
  --format xml --exclude tools --exclude reasoning \
  --output transcript.xml
```

沒有 `--output` 時，stdout 只會包含該文件內容。檔案輸出是私人的、且以原子操作寫入；除非提供 `--force`，否則拒絕寫入已存在的路徑。

Markdown 適合人類與代理程式閱讀。XML 使用明確的型別化元素，是權威的結構化格式。兩者都保留持久保存的序數（ordinal），因此經過篩選產生的缺口仍然可見。

`--exclude` 可以重複指定或用逗號分隔。類別如下：

- `tool-calls`
- `tool-results`
- `reasoning`
- `permissions`
- `diagnostics`
- `handoffs`
- `tools`（兩種工具類別的簡寫）

使用者與助理訊息、壓縮摘要，以及繼承隔離的揭露說明都不能被排除。排除只作用於頂層項目；排除工具呼叫並不會移除嵌入在保留的權限項目中的被請求工具。

助理進度更新是主幹的一部分。Markdown 會將它們列在 `Assistant progress` 標題下，XML 則使用 `<assistant-progress>` 元素，因此它們與助理的逐字文字保持可區分。供應商是以精簡形式回傳它們的；請不要把它們引用為助理的確切原話。在分享的純文字對話記錄中會使用相同的標籤 `Assistant Progress`。

Garcon Script 請求是 `tool-calls` 項目，指令稿結果與子聊天或監看更新則是 `tool-results` 項目。匯出使用的是經過遮罩的投影。指令稿請求會保留其工具識別碼與種類，並將原始碼替換為 `{unavailable: 'redacted'}`；而指令稿結果則省略來源執行器 ID。格式錯誤、混雜或過大的請求會顯示為被拒絕的佔位項目，並附上其訊框錯誤代碼。

匯出是透過執行中、已驗證的伺服器讀取 Garcon 的權威帳本。工作階段原生參照與供應商私有中繼資料不會進入正規化的合併過程。分享則是獨立的機制：分享會發布一份持久保存的公開快照，而匯出則是讀取目前的私人帳本，不會改變分享狀態。

匯出、分享與交接產物共用每個控制器同時最多四份進行中對話記錄快照的限制。准入檢查發生在讀取快照之前，並持續持有到轉譯完成為止。超額的請求會以可重試的 HTTP 503 `TRANSCRIPT_WORK_BUSY` 失敗；它們不會排入佇列，也不會自動重試。每個對話記錄工作程序除了正在執行的作業外，最多也只允許八個等待中的作業。

## 交接產物 {#handoff-artifacts}

建立一份有大小上限的 XML 投影，供整個聊天的摘要整理使用：

```bash
garcon-cli --runtime controller handoff 1785337200123456 \
  --context-window-size 131072 --output handoff.xml
```

`handoff` 是唯讀操作：它不建立聊天、不變更代理程式或擁有者、不啟動執行，也不在對話記錄中附加任何列。

上下文視窗是接收這份內容的模型的 token 容量。Garcon 會用通用的估算方式將產物限制在該容量的 75%，為指令與回覆保留餘裕。Token 的使用量會因模型而異。

每個保留的來源元素都帶有它持久保存的序數。缺口標記與檔案回條會揭露被省略或節錄的項目、對話記錄檢視與水位標記、估計用量、位元組數以及 SHA-256 雜湊值。

助理進度更新會以 `<assistant-progress>` 元素保留。在預算吃緊的情況下，它們的排序緊接在助理文字之下，並與 read、grep、glob 和 list 呼叫共用相同的優先順序。

若要進行全面的高層次綜合整理，請使用交接產物。若要精確地列舉與逐字引用，請使用完整的 XML 匯出。

## 非同步送達與引導 {#asynchronous-delivery-and-steering}

`resume-async` 會向現有聊天提交請求，並在 Garcon 接受後立即返回。該輪次在 SPA 中保持可見且可停止，並繼承目標聊天已儲存的執行設定。

```bash
garcon-cli --runtime controller resume-async 1785337200123456 \
  "Implement the reviewed changes and run the focused tests."
```

如果目標忙碌中，該指令會以 `3` 結束，既不排入佇列也不引導。傳入 `--allow-steer` 則改為將訊息送達執行中的輪次。`--allow-steer` 絕不排入佇列：

```bash
garcon-cli --runtime controller resume-async 1785337200123456 \
  --allow-steer \
  --message-title "New blocker" \
  --message-style error \
  "Also update the migration test."
```

成功的輸出會標明 `delivery: new-turn|steer` 和已接受的輪次 ID。`--json` 會輸出一個帶版本號的封包，其中包含精確的回條、送達方式、委派上層、衍生關係、伺服器執行個體與工作區。對於引導（steer），`steerAcknowledgement` 會在 Garcon 寫入指引但未取得供應商回條時回報 `submitted`；當供應商確認收到時則回報 `confirmed`。純文字輸出會標示未確認的提交。無論是哪一種確認狀態，都不能保證模型確實遵循了指引。Garcon 對於執行／引導競爭狀態的重試次數設有上限。在重新傳送未確認的指引之前，請先檢查回應內容。

透過執行器閘道執行時，兩個繼續聊天的指令都會先讀取一份包含一則訊息的快照。聊天必須在範圍內，且呼叫者需要**聊天中繼資料**和**讀取對話記錄**。接著兩者都會嘗試執行（Run），這需要**啟動與繼續聊天**規則，即使聊天正處於忙碌狀態也一樣。

- `resume-async` 會繼承已儲存的權限模式，包括 `manualBypass` 和 `bypassPermissions`。即使呼叫者沒有「**控制執行中的聊天**」和「回答供應商權限要求」這兩項權限，仍可在閒置的聊天中啟動輪次。
- `--allow-steer` 只改變忙碌時的送達方式。只有當執行（Run）被明確拒絕且回傳 HTTP 409 `SESSION_BUSY` 時，才允許嘗試引導（Steer），而引導同樣需要「控制」權限。僅有「控制」權限本身無法透過這個指令進行引導。任何拒絕都會結束本次送達。如果輪次在嘗試引導之前就結束了，CLI 可以重試原本的執行（Run）。
- 同步且相同代理程式的 `resume` 絕不引導。在以任一略過模式儲存的閒置聊天上，必須用 `--permissions` 明確選擇一個支援的模式，否則執行（Run）會回傳 HTTP 422 `EXPLICIT_BYPASS_REQUIRED`。在忙碌的聊天上發出的新轉發執行請求會先回傳 HTTP 409 `SESSION_BUSY`。明確指定的模式會使用所屬執行器的權限清單與該聊天目前的擁有權世代。
- 讀取回條需要「控制」權限，這獨立於准入（admission）權限之外。這也適用於同步的 `start` 與帶提示詞的 `fork`。回條被拒絕並不會取消已被接受的輪次。

個別的請求以及額外授權（例如標籤操作需要的「維護」（Maintenance）權限）的說明，請參閱[轉發的操作與授權檢查](./executor/cli.md#forwarding-allowlist)。

Codex 的非同步問題屬於對話訊息，不是待處理的權限要求。在瀏覽器中，當代理程式繼續工作時，每個行內問題都可以獨立回答。回答使用與 `resume-async --allow-steer` 相同的「引導或啟動」政策，絕不使用佇列或 `permission-answer`。CLI 可以透過 `resume-async --allow-steer` 傳送帶有上下文的文字回答；沒有獨立的問題選項指令。

已提交的答案會保留為一般的對話記錄訊息。已記錄的回答或成功的引導並不能證明模型已經讀過它。問題在輪次結束後仍然可以回覆，但來自先前代理程式擁有權的控制項會變成唯讀。尚未送出的表單草稿與本機的關閉狀態會在分頁內切換聊天時保留，但在瀏覽器重新載入後就不會保留。原生重新載入在原生歷程記錄提供結構化問題時會保留它們；有歧義的舊版記錄則會保持為純文字，而不會被猜測成互動表單。

CLI 結束代碼：

| 代碼 | 含義 |
| --- | --- |
| `0` | 指令成功完成 |
| `1` | 已接受的代理程式輪次失敗 |
| `2` | 引數、選項選擇或請求無效 |
| `3` | 運作、傳輸、忙碌或無法使用方面的結果 |
| `4` | 已接受的輪次被停止，或其所屬聊天被刪除 |
| `130` | 終端機中的指令遭到中斷 |

## 呈現列與停止 {#presentation-rows-and-stop}

`add-row` 會附加一筆持久保存、僅供呈現的記錄列，而不提交代理程式工作。它不會被納入模型上下文，也不會被對話記錄搜尋收錄。

```bash
garcon-cli --runtime controller add-row 1785337200123456 \
  --color 7c3aed,c4b5fd \
  --markdown \
  --collapsible \
  --title "Consultation status" \
  "**The architecture review is complete.**"
```

`add-row --json` 會輸出一個帶版本號的封包，其中包含完整的相關聯伺服器回應，包括持久序數、對話記錄檢視、呈現方式、格式、揭露資訊、時間戳記，以及該列是新附加的還是以重複項重播的。

`stop` 會透過與 SPA「停止」按鈕相同的指令來中斷目前的輪次：

```bash
garcon-cli --runtime controller stop 1785337200123456
```

`stop --json` 會輸出一個帶版本號的封包，其中包含以聊天為範圍的停止回條、權威結果與執行控制狀態。當停止協定本身不提供受影響的輪次 ID 時，它不會憑空捏造一個。

如果佇列中有訊息，停止會暫停該佇列。在傳送新的直接輪次之前，請先在 Garcon 中恢復佇列。Ctrl-C 只會讓終端機脫離連線，並不會傳送「停止」。

## 連線規則 {#connection-rules}

CLI 連線到在同一個作業系統帳號下執行的控制器或執行器：

- `--config-dir <directory>` / `GARCON_CONFIG_DIR` 選擇設定根目錄（預設為 `~/.garcon`，Windows 上為 `%USERPROFILE%\.garcon`）。
- `--runtime auto|controller|executor` / `GARCON_RUNTIME` 選擇角色（預設為 `auto`）。

旗標會覆寫環境變數；空的環境變數值視為未設定。工作區旗標只設定控制器的儲存空間。CLI 會從控制器得知作用中的工作區。它不會使用控制器的網頁 URL，即使網頁監聽端使用 `--port 0` 或路徑前綴也一樣。請一起升級 CLI、控制器與工作程序。不再接受 `--server` 和 `--runtime-origin`；請將它們從指令與啟動指令稿中移除。舊版本殘留的 `runtime.json` 檔案已不被使用，可以刪除；目前沒有任何 Garcon 程序會讀取它們。

在 Linux 和 macOS 上，控制器監聽於 `<config-dir>/.ipc/cli.sock`，執行器則監聽於 `<config-dir>/executor/.ipc/cli.sock`。這些目錄和 socket 僅限擁有者存取。每個完整的 socket 路徑都必須能放進 **103 bytes** 內（包含目錄與檔名）；如果放不下，請選擇更短的設定根目錄。請使用支援本機 Unix socket 的檔案系統。原生 Windows 則為每個設定根目錄、帳號和角色使用私人的本機具名管道（named pipe）。本機 CLI 連線沒有連接埠探索檔、bearer token、Proxy、重新導向或 TCP 回退路徑。在容器或 WSL 中，請在與端點相同的環境中執行 CLI；單純共用一個設定資料夾並不能共用一個即時的連線。

`auto` 只在恰好存在一個端點時才會自動選擇。如果兩個端點都存在，請選擇 `--runtime controller` 或 `--runtime executor`，即使其中一個端點已過時或忙碌也必須指定。如果兩者都不存在，請啟動預期的角色或修正設定根目錄。明確指定角色時只會檢查該角色自己的端點。選擇完成後，過時的端點、錯誤的擁有者、被拒絕的閘道或中斷連線的控制器都會讓指令失敗，而不會改選另一個角色。當機後留下的過時 socket 會由該角色的下一個合法程序回收，而不是由 CLI 回收。診斷訊息會送到 stderr，而不是 JSON 的 stdout。

每個連線都會驗證作業系統的對端身分。CLI 會在執行指令之前先擷取本機端點的世代與控制器執行個體資訊。它不會透過替換後的端點送出待執行的操作，也不會針對新的控制器重試該操作。若要連線到目前的執行個體，請啟動一次新的呼叫；不確定的寫入則依照該操作自身的規則進行復原。

在 Unix 上，`SIGTERM`、`SIGINT`、`SIGHUP` 和 `SIGQUIT` 會要求原生伺服器、控制器或執行器依正常程序關閉。重複傳送這些訊號並不會強制結束程序。在 Windows 上，Ctrl-C 會要求關閉；Ctrl-Break 和關閉主控台視窗則不會執行 Garcon 的關閉處理常式。

控制器和執行器會將解析後的 `GARCON_CONFIG_DIR` 與明確的 `GARCON_RUNTIME` 傳給供應商子程序和終端機。產生的後續指令與工單重試前綴也會帶有該根目錄與明確的角色。執行器仍然需要另外取得工作區 CLI 授權。不要為了連到本機端點而削弱供應商的沙盒規則。

執行 `garcon-cli --help` 可查看完整的指令與選項參考。
