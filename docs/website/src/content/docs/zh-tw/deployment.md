---
title: "部署與網路"
description: "透過 HTTPS 安全地對外提供 Garcon 服務、保留 URL 前綴與 WebSocket 升級，並設定控制器與工作程序的公開位址。"
---

在你信任的機器上執行控制器，然後只開放你的瀏覽器和工作程序需要的端點。Garcon 是單一使用者的工作區，預設啟用身分驗證。

## 本機與遠端存取 {#local-and-remote-access}

預設的控制器監聽 `127.0.0.1:8080`。如果 Proxy 在同一台主機上，請保留這個回送位址繫結。對於容器或獨立的受保護 Proxy，請繫結到可連線的網路介面，並用防火牆或網路規則限制對後端的存取。

```sh
garcon-controller --bind-address 127.0.0.1 --port 8080 \
  --public-url https://garcon.example.com
```

在開放公開存取之前，請先透過回送位址完成帳號設定。然後確認可以透過公開 URL 登入。遠端瀏覽器存取請使用 HTTPS。請勿在面向網際網路的伺服器上使用信任本機的身分驗證略過功能。

## 反向 Proxy {#reverse-proxy}

Garcon 使用普通的 HTTP 加上 WebSocket 升級。完整的 Proxy 必須轉發瀏覽器的 `/ws` 和執行器端點，而不只是首頁。遠端執行器會對同一個端點開啟兩個並行的 socket，分別用於主要控制流量和大量傳輸流量。

對於已設定好 TLS 的 nginx，請在 `http` 區塊中定義升級對應：

```nginx
map $http_upgrade $connection_upgrade {
    default upgrade;
    '' close;
}
```

在 HTTPS 的 `server` 區塊內，保留路徑與升級標頭：

```nginx
client_max_body_size 50m;

location / {
    proxy_pass http://127.0.0.1:8080;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $connection_upgrade;
    proxy_read_timeout 3600s;
}
```

這些區塊假設憑證簽發、HTTP 轉 HTTPS 重新導向和存取控制都已另外設定好。轉發標頭不會決定 Garcon 的公開 URL；請明確設定 `--public-url`。

若要在單一受信任的 nginx Proxy 後方依用戶端位址進行速率限制，請在 location 區塊內加入以下指令，並在啟動控制器時加上 `--trust-proxy`。只有在用戶端無法直接連到後端，且 Proxy 會覆寫這兩個標頭的情況下，才啟用此選項。

```nginx
proxy_set_header X-Forwarded-For $remote_addr;
proxy_set_header X-Real-IP $remote_addr;
```

這個主體大小上限與 Garcon 預設的 50 MiB 請求上限相符（`GARCON_MAX_REQUEST_BODY_SIZE=52428800`）。如果你變更該設定，請同步調整 Proxy 的上限。nginx 預設的 1 MiB 上限可能會在 Garcon 收到之前，就以 HTTP 413 拒絕附件和檔案儲存；個別附件的限制仍然適用。

## 路徑前綴 {#path-prefixes}

同一個已建置的應用程式不需要重新建置，就能掛載在巢狀子路徑下執行：

```sh
garcon-controller --base-path /tools/garcon \
  --public-url https://garcon.example.com/tools/garcon/
```

使用 `location /tools/garcon/` 搭配 `proxy_pass http://127.0.0.1:8080`，且 `proxy_pass` 結尾不要加斜線。保留原始前綴；不要把它去掉，也不要改寫回應主體。不帶尾斜線的基底掛載路徑會重新導向到帶斜線的形式，並保留查詢字串。設定掛載路徑之外的請求會回傳 404。

公開 URL 的路徑必須與基底路徑相符。轉發標頭無法推斷路徑改寫。請透過 Garcon 執行正式版建置，不要用一般的靜態伺服器或 `vite preview`，因為執行時期掛載路徑是由 Garcon 注入的。

一個來源（origin）是設計給單一 Garcon 安裝使用的。URL 前綴無法隔離瀏覽器儲存空間。將安裝環境移到另一個前綴時，請關閉它的分頁並清除舊的 Service Worker 與網站資料。這會移除瀏覽器本機的偏好設定與草稿，但不會移除伺服器上的聊天。

## 工作程序網路 {#worker-networking}

公開的執行器 URL 可以使用自訂路徑和查詢字串。請將兩個 WebSocket 升級都路由到適當的內部路徑。主動連線至控制器的工作程序需要能存取設定掛載路徑下的 `/executor/<executor-id>`。連線至監聽端工作程序的控制器則使用該工作程序的 `/executor` 端點，或其設定的 Proxy 路徑。不要僅為了連接工作程序而暴露不相關的控制器路由。

請保持啟用 TLS 憑證驗證。對於位於 TLS 終結器後方的工作程序，`--no-tls` 只用在其受保護的後端，並對外公布外部的 `wss:` 端點。Noise 加密不會保護瀏覽器 HTTP，也不會隱藏外層傳輸中繼資料。請參閱[連接機器](/zh-tw/executors/connect/)。

## 驗證部署 {#verify-a-deployment}

透過公開 URL 測試登入、一般聊天、互動式終端機和檔案讀取。連接一個工作程序，並同時檢查主要連線就緒狀態和大量傳輸連線的健康狀態。重新整理深層的應用程式 URL。在散佈產生的分享與初始設定 URL 之前，請先確認其通訊協定、主機和前綴是否正確。
