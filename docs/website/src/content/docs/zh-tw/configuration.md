---
title: "伺服器設定"
description: "查閱 Garcon 伺服器與執行器的選項、環境變數、儲存選擇器、TLS 旗標與設定優先順序。"
---

明確的旗標會覆寫非空的環境變數，而環境變數會覆寫預設值。相對的設定根目錄會以程序的目前工作目錄為基準解析。以下範例假設這些二進位檔都在你的 `PATH` 中。

## 控制器選項 {#controller-options}

```sh
garcon-controller --port 8080 --bind-address 127.0.0.1 \
  --project-base-dir /srv/repos
```

| 旗標 | 環境變數 | 用途 |
| --- | --- | --- |
| `--port` | `GARCON_PORT` | 監聽連接埠；設為 `0` 會自動選擇可用的連接埠 |
| `--bind-address` | `GARCON_BIND_ADDRESS` | 監聽介面；預設為回送位址 |
| `--base-path` | `GARCON_BASE_PATH` | 使用者介面、API 和 WebSocket 的執行時期掛載路徑 |
| `--public-url` | `GARCON_PUBLIC_URL` | 用於初始設定與分享中繼資料的外部 HTTP(S) 基底網址 |
| `--with-local-executor`、`--without-local-executor` | `GARCON_LOCAL_EXECUTOR` | 預設啟動受管理的本機工作程序，或停用它以僅執行遠端工作 |
| `--executor-binary` | `GARCON_EXECUTOR_BINARY` | 本機工作程序路徑，預設為控制器旁邊的可執行檔 |
| 僅限環境變數 | `GARCON_MAX_SESSIONS` | 本機與遠端執行器共用的工作階段上限。預設為 50。設為 `0` 表示不限數量。工作流程步驟會等待容量。 |
| `--disable-auth` | `GARCON_DISABLE_AUTH` | 停用登入和初次帳號設定。任何能連上伺服器的人都能取得完整存取權限 |
| `--trust-proxy` | `GARCON_TRUST_PROXY` | 在[受信任的 Proxy](/zh-tw/deployment/#reverse-proxy) 後方使用轉發的用戶端位址來計算速率限制 |
| `--config-dir` | `GARCON_CONFIG_DIR` | 設定根目錄，預設為 `~/.garcon` |
| `--workspace` | `GARCON_WORKSPACE` | 設定根目錄下具名的控制器工作區 |
| `--workspace-dir` | `GARCON_WORKSPACE_DIR` | 明確指定的控制器工作區目錄 |
| `--project-base-dir` | `GARCON_PROJECT_BASE_DIR` | 檔案系統存取邊界 |

若要查看已安裝版本的完整選項清單，請執行 `garcon-controller --help`。變更基底路徑只需要重新啟動，不需要重新建置資產。它的公開 URL 必須使用相同的路徑。工作區選擇器只設定控制器的儲存位置，不影響 CLI 探索或工作程序狀態。

## 執行器選項 {#executor-options}

以 `garcon-executor` 啟動。使用相同的設定根目錄慣例，並明確指定 `--project-base-dir`。連線方向只能二選一：使用 `GARCON_CONTROLLER_URL` 環境變數認證資訊向外連線，或使用 `--listen <port>` 建立工作程序監聽端。

| 選項 | 用途 |
| --- | --- |
| `GARCON_CONTROLLER_URL` | 完整的私人控制器連線 URL；不是 argv 命令列參數 |
| `--listen` | 工作程序監聽連接埠 |
| `--bind-address` | 監聽端工作程序的網路介面 |
| `--tls-cert`、`--tls-private-key` | 直接使用監聽端 TLS 時兩者都必須提供 |
| `--no-tls` | 明確使用未加密的外層傳輸，僅用於受保護的 Proxy 或私人網路部署 |
| `--allow-unverified-tls` | 為主動連線的工作程序停用外層憑證驗證；建議改用正確且受信任的憑證 |
| `--advertise-url` / `GARCON_EXECUTOR_ADVERTISE_URL` | 完整的公開工作程序端點；不會啟用監聽端 TLS |

不要同時使用 TLS 憑證檔案和 `--no-tls`。當控制器 URL 為 `wss:` 時，主動連線的工作程序會拒絕 `--no-tls`。每個連線仍然都需要 Noise 驗證。在組合服務定義之前，請先閱讀[連線程序](/zh-tw/executors/connect/)。

## 原生可執行檔與環境 {#native-executables-and-environment}

| 環境變數 | 整合對象 |
| --- | --- |
| `CLAUDE_BINARY` | Claude Code 可執行檔 |
| `GARCON_CODEX_CLI` | Codex 可執行檔 |
| `GARCON_ANTIGRAVITY_BINARY` | Google Antigravity CLI。如果包裝程式攔截了 ACP 命令，請指定執行器上 `agy` 的絕對路徑。 |
| `GARCON_ANTIGRAVITY_AUTH_METHOD` | `oauth-personal`、`gemini-api-key` 或 `agent-platform`（`oauth-personal` 涵蓋企業帳號） |
| `GEMINI_API_KEY` | Antigravity API 金鑰 |
| `GARCON_CURSOR_BINARY` | Cursor Agent 可執行檔 |
| `CURSOR_API_KEY` | Cursor 原生 API 金鑰 |
| `AMP_BINARY` | Amp 可執行檔 |
| `FACTORY_BINARY` | Factory Droid 可執行檔 |
| `GARCON_FX_BINARY` | 所選執行器上的 Vercel fx 可執行檔 |
| `GARCON_PI_BINARY`、`PI_BINARY` | Pi 可執行檔 |
| `PI_CODING_AGENT_DIR` | Pi 設定與資料目錄，預設為 `~/.pi/agent` |
| `PI_CODING_AGENT_SESSION_DIR` | Pi 原生工作階段目錄 |
| `GARCON_TERMINAL_SHELL` | 終端機 shell |

請在執行的機器或容器上設定這些變數。透過控制器並不能用它們來設定另一個執行器。供應商設定檔和代理程式原生登入有不同的歸屬；請參閱[跨機器的認證資訊](/zh-tw/executors/providers/)。

## CLI 探索 {#cli-discovery}

`--config-dir` 選擇本機根目錄。`--runtime controller|executor|auto` 選擇已驗證的本機角色。`--executor local|<uuid>` 透過該來源選擇執行目標。執行器 ID 不是執行環境選擇器，也不是遠端 HTTP URL。

當兩個角色都有本機端點時，請明確指定其中一個。端點路徑與自動選擇方式請參閱 [CLI 連線規則](/zh-tw/cli-reference/#connection-rules)。

## 瀏覽器偏好設定 {#browser-preferences}

介面和快速鍵偏好設定只屬於個別瀏覽器。供應商、自動化、執行器指派和其他伺服器設定則視情況由控制器工作區或設定儲存區共用。請參閱[設定參考](/zh-tw/settings/)，不要試圖把介面偏好設定編碼成伺服器旗標。
