---
title: "連接機器"
description: "使用 TLS、私人認證資訊、就緒檢查與選用的 CLI 規則，以任一方向連接 Garcon 工作程序。"
---

兩端請使用相同的 Garcon 組建來設定。連線 URL 含有密鑰：不要讓它出現在提交、螢幕截圖、代理程式對話記錄、指令參數或日常記錄中。

## 選擇方向 {#choose-a-direction}

| 連線 | 適用情況 |
| --- | --- |
| [工作程序 → 控制器](#worker-connects-outward) | 工作程序可以連到控制器，但不接受連入流量。 |
| [控制器 → 工作程序](#controller-connects-to-a-listener) | 工作程序擁有控制器可連到的穩定位址。 |

箭頭顯示由哪台機器發起連線。連線建立後，流量會雙向流動。

## 準備控制器 {#prepare-the-controller}

對於位於 TLS Proxy 後方的控制器，請明確設定其公開 URL。如果掛載在子路徑下，請一致地設定這兩個值：

```sh
garcon-controller \
  --base-path /garcon \
  --public-url https://controller.example.com/garcon/
```

這會為控制器主機上的 Proxy 保留預設的回送位址繫結。對於容器或獨立的 Proxy 主機，請繫結到可連線的網路介面，並限制直接存取後端。在 Proxy 端保留前綴，且 Proxy 必須支援對執行器端點的兩個並行 WebSocket 升級。僅靠轉發標頭並無法設定 Garcon 的公開位址。

## 工作程序向外連線 {#worker-connects-outward}

1. 開啟**設定 > 伺服器 > 執行器**，新增一個連線到控制器的執行器。
2. 將產生的完整連線 URL 儲存在工作程序上的私人檔案或服務密鑰中。該 URL 帶有 `#secret=...` 片段。
3. 將該認證資訊放在環境變數中啟動工作程序，而不是放在 `--connect` 參數中：

```sh
GARCON_CONTROLLER_URL="$(cat /private/controller-connection-url)" \
garcon-executor \
  --config-dir "$HOME/.garcon" \
  --project-base-dir /srv/repos
```

若要在控制器上匯出 URL 而不將它印到畫面上，請使用實際的執行器 ID 執行 `garcon-cli executor connection <executor-id> --output ./worker-connection.txt`。將新產生的檔案私下傳輸到工作程序。此指令會拒絕覆寫現有的檔案。

認證資訊檔案請使用 `0600` 權限和受信任的操作者帳號。Garcon 會在啟動供應商和終端機子程序之前先讀取並清除該環境變數，但具特權的程序和服務診斷工具仍能檢視初始環境變數。

## 控制器連線至監聽端 {#controller-connects-to-a-listener}

準備好工作程序帳號可讀取的憑證和私密金鑰，再啟動工作程序：

```sh
garcon-executor --listen 19781 --bind-address 0.0.0.0 \
  --tls-cert /private/fullchain.pem --tls-private-key /private/key.pem \
  --config-dir "$HOME/.garcon" --project-base-dir /srv/repos
```

明確顯示現有的監聽端認證資訊：

```sh
garcon-executor connection-url \
  --config-dir "$HOME/.garcon" \
  --advertise-url wss://worker.example.com:19781/executor
```

將該 URL 貼到一筆**控制器連線至執行器**類型的項目。顯示指令本身不會啟動工作程序或建立認證資訊。它的 stdout 輸出屬於敏感資訊。請將萬用字元繫結位址替換為可連線的主機名稱。

在受保護的 TLS Proxy 後方，請用 `--no-tls` 取代兩個 TLS 旗標，將原始監聽端限制為只接受來自 Proxy 的連線，並對外公布外部的 `wss:` URL。不要同時使用 TLS 旗標和 `--no-tls`。憑證更新需要重新啟動工作程序。

## 驗證連線 {#verify-the-connection}

在「執行器」頁面確認就緒狀態。在目標上測試目錄瀏覽、檢視其模型清單，然後在預期的資料夾中啟動一項無害的任務。主要連線與大量傳輸連線的健康狀態是分開的；如果聊天正常但檔案或 Git 不正常，請兩者都檢查。

每個連線都使用強制性的 Noise 共用密鑰加密，包括 `ws:` 連線。TLS 則另外保護外層傳輸中繼資料與憑證身分。不要為了掩蓋主機名稱錯誤或缺少 CA 等問題，而將「允許未驗證的 TLS 憑證」當作常規修復手段開啟。請參閱[安全性說明](/zh-tw/security/)。

若要檢查執行中的應用程式，請[從手機預覽遠端的變更](/zh-tw/browser/#preview-a-remote-change-from-your-phone)。讓開發伺服器繼續繫結在工作程序的 localhost 上，並在該工作程序上開啟分頁。

## CLI 授權 {#cli-grants}

在**設定 > 伺服器 > 執行器**中，點選遠端工作程序的**權限**連結並開啟 **CLI 規則**。除非工作程序帳號下執行的程序需要發出 Garcon CLI 指令，否則請將它們保持為**關閉**。工作程序的 Script 規則在同一個頁面編輯，並獨立生效。

| 預設組合 | 操作 |
| --- | --- |
| 關閉 | 拒絕工作程序的 CLI 存取。這是新執行器的內建預設值，此時工作程序仍能執行遠端代理程式。 |
| 唯讀 | 允許讀取聊天中繼資料、對話記錄、工單和排程。 |
| 特權 | 允許除了**工作區維護**以外的所有操作，並將**允許執行器管理**關閉。 |
| 管理員 | 允許所有操作。 |
| 自訂 | 將每項操作設為**允許**或**拒絕**。編輯預設組合會切換到自訂。 |

請在「**CLI 可以在哪裡運作？**」下為預設組合選擇範圍。

| 範圍 | 對已知目標的直接操作 | 聊天清單與搜尋 | 共用排程 |
| --- | --- | --- | --- |
| 僅此執行器 | 來源執行器 | 來源執行器 | 超出範圍 |
| 直接存取其他執行器 | 任何執行器 | 來源執行器 | 超出範圍 |
| 所有執行器（含共用搜尋） | 任何執行器 | 所有執行器 | 受排程規則與相關授權約束 |

執行 CLI 的執行器就是來源，而這些規則只屬於該工作程序。**僅此執行器**將指定執行器的聊天操作限制為該工作程序自己的聊天。**直接存取其他執行器**還允許存取任何機器上的已知聊天或執行器，包括本機，但清單和搜尋仍留在該工作程序上。**所有執行器（含共用搜尋）** 還會跨執行器列出和搜尋。每項操作仍然需要它自己的規則設為**允許**。另外個別授予、且沒有執行器目標的操作（例如讀取和更新工單），在每一個範圍下都能存取整個工作區的資料。新執行器的內建預設值是所有操作都被拒絕，且範圍為**僅此執行器**。「執行器」設定中的**預設值**決定新執行器會取得的規則。本機 CLI 是獨立的。它使用到控制器的私人連線，沒有 CLI 規則。

當允許**啟動與繼續聊天**時，即使**回答供應商權限要求**和**控制執行中的聊天**被拒絕，工作程序仍可以透過 `resume-async` 在範圍內的聊天上啟動輪次，並使用該聊天已儲存的 `manualBypass` 或 `bypassPermissions` 模式。兩個繼續聊天的指令也都需要**聊天中繼資料和片段**和**讀取對話記錄**。**控制執行中的聊天**則是引導和讀取回條時所必需的。請參閱[透過閘道繼續聊天](/zh-tw/cli/#resuming-through-an-executor-gateway)。

**允許執行器管理**是一個獨立的開關，預設為關閉。沒有它，工作程序就無法顯示連線認證資訊或指派供應商。請參閱[權限邊界](/zh-tw/permissions/#keep-boundaries-explicit)和 [CLI 目標指定](/zh-tw/cli/#runtime-and-execution-target)。

## Docker 工作程序 {#docker-workers}

使用儲存庫中獨立的 `docker-compose.executor.yml`，搭配 Compose 2.30 或更新版本、私人的 `executor.env`，以及獨立的工作程序資料卷。不要將它與控制器的 Compose 檔案合併使用，也不要共用狀態。[Docker 工作程序](/zh-tw/executor-docker/)包含了兩個方向的完整設定範例。
