---
title: "Docker 工作程序"
description: "執行具有獨立持久狀態的 Garcon 執行器容器，設定任一連線方向並驗證就緒狀態。"
---

控制器和每個工作程序請使用相同的映像修訂版本。獨立的 `docker-compose.executor.yml` 需要 Docker Compose 2.30 或更新版本，並且會讓工作程序的資料卷與控制器狀態分開。

## 準備主動連線的工作程序 {#prepare-a-dialing-worker}

此步驟需要一個工作程序可以連到的 [HTTPS 反向 Proxy](/zh-tw/deployment/#reverse-proxy)。將兩個 WebSocket 連線都轉發到控制器。在控制器的 `.env` 中設定外部的 HTTPS URL，並將範例主機名稱換成你自己的。

```dotenv
GARCON_PUBLIC_URL=https://garcon.example.com
```

沒有這項設定時，容器的萬用字元監聽端會對外公布使用控制器連接埠的 `ws://127.0.0.1` 位址。從工作程序看去，那個位址會指回工作程序自己。

在產生連線 URL 之前，請先重新建立控制器。在控制器的程式碼庫中執行

```sh
docker compose up --no-build -d garcon
docker compose exec garcon garcon-cli executor create \
  --label 'Build machine' --direction executor-connects
```

接下來全程將 `<executor-id>` 替換為回傳的 UUID（不包含尖括號）。在不顯示內容的情況下，將連線資訊匯出到一個新的私人環境檔案：

```sh
(
  set -euC
  umask 077
  printf 'GARCON_CONTROLLER_URL=' > executor.env
  docker compose exec -T garcon garcon-cli executor connection <executor-id> >> executor.env
)
```

以僅檔案擁有者可讀寫的權限，將該檔案安全地傳輸到工作程序主機。不要讓它進入版本控制或日常記錄。若要使用程式碼庫之外的私人路徑，請設定 `GARCON_EXECUTOR_ENV_FILE`。容器管理員仍能檢視環境變數中的密鑰；這並不能將認證資訊對他們隔離。

在工作程序主機上，使用含有 Compose 檔案的程式碼庫並設定 `.env`：

```dotenv
GARCON_IMAGE=ghcr.io/cfal/garcon:main
GARCON_PROJECT_DIR=/home/you/repos
```

在啟動容器之前，請先確認工作程序能連到 Proxy 且信任其 TLS 憑證。若要建立可重複的部署，請使用相符且鎖定版本的 `sha-<full commit SHA>` 映像。專案目錄必須可供 UID/GID 1000 存取，並在容器內顯示為 `/projects`。

```sh
docker compose -p garcon-worker -f docker-compose.executor.yml pull executor
docker compose -p garcon-worker -f docker-compose.executor.yml up --no-build -d
```

不要將此檔案與控制器的 Compose 檔案合併使用。每個獨立的工作程序都使用不同的專案名稱。這份獨立設定不會發布任何連接埠，因為這個工作程序是向外連線。

## 執行監聽端工作程序 {#run-a-listening-worker}

在 Compose 檔案旁建立 `executor-listen.yml`。移除主動連線工作程序的認證來源，不要同時設定兩個方向：

```yaml
services:
  executor:
    env_file: !reset []
    environment:
      GARCON_CONTROLLER_URL: ""
    command:
      - garcon-executor
      - --project-base-dir
      - /projects
      - --listen
      - "19781"
      - --bind-address
      - 0.0.0.0
      - --tls-cert
      - /run/executor-tls/fullchain.pem
      - --tls-private-key
      - /run/executor-tls/key.pem
    ports:
      - "19781:19781"
    volumes:
      - /private/executor-tls:/run/executor-tls:ro
```

請將連入流量限制為僅來自控制器。讓非 root 的容器帳號可以讀取 TLS 檔案，同時保持私密金鑰不對外公開。在此模式下，每條指令都要同時使用這兩個 Compose 檔案：

```sh
docker compose -p garcon-worker -f docker-compose.executor.yml -f executor-listen.yml up --no-build -d
```

請將監聽端 URL 直接寫入新的私人檔案，不要在終端機顯示：

```sh
(
  set -euC
  umask 077
  mkdir -p "$HOME/.config/garcon-onboarding"
  docker compose -p garcon-worker -f docker-compose.executor.yml -f executor-listen.yml \
    exec -T executor garcon-executor connection-url \
    --advertise-url wss://worker.example.com:19781/executor \
    > "$HOME/.config/garcon-onboarding/listener-connection.txt"
)
```

將該檔案安全地傳給控制器操作者，然後從控制器主機註冊它：

```sh
docker compose exec -T garcon garcon-cli executor create \
  --label 'Listening worker' --direction controller-connects \
  --connection-url - < "$HOME/.config/garcon-onboarding/listener-connection.txt"
```

在受保護的 TLS Proxy 後方，請將這兩個 TLS 旗標替換為 `--no-tls`，將後端主機繫結限制為僅供 Proxy 存取，並對外公布外部的 `wss:` URL。憑證更新後請重新啟動工作程序。

## 驗證與授權 {#verify-and-authorize}

從控制器執行：

```sh
docker compose exec garcon garcon-cli executor wait <executor-id> --ready --timeout 60
```

指派所需的 API 設定檔，並在工作程序上驗證原生代理程式的身分。測試瀏覽 `/projects`，然後執行一項無害的任務。除非容器中的程序需要透過 CLI 控制 Garcon，否則讓工作程序的 [CLI 規則](/zh-tw/executors/connect/#cli-grants)保持為**關閉**。**允許執行器管理**是一個獨立的開關。

## 保存與升級 {#persist-and-upgrade}

工作程序狀態存放在其私人資料卷中的 `/home/garcon/.garcon/executor` 下。代理程式原生狀態、SSH、Git 和技能使用各自獨立的工作程序資料卷。重新建立映像會保留它們；刪除資料卷則不會。因為容器中無法使用安裝在主機上的工具，請將專案語言執行環境加入衍生映像。

請拉取與控制器相同修訂版本的映像，並重新建立工作程序。在恢復工作之前，請檢查就緒狀態和大量傳輸連線的健康狀態。不要依賴重新啟動來恢復執行中的輪次或未送達的變更回應。
