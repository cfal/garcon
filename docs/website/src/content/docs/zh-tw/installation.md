---
title: "安裝"
description: "在 Linux x86-64 或搭載 Apple Silicon 的 macOS 上安裝 Garcon，或從原始碼建置、使用 Docker 安裝，準備專案掛載和代理程式認證資訊，並讓控制器與工作程序的版本保持一致。"
---

先安裝控制器。只有當你需要另一台機器的儲存庫、認證資訊或運算能力時，才新增執行器。控制器和工作程序應執行相同的 Garcon 提交版本。

首次執行之後，請使用 systemd、macOS LaunchAgent 或 Windows 工作排程器[在登入時啟動 Garcon](/zh-tw/services/)。

## Linux 與 macOS {#linux-and-macos}

<span id="linux-x86-64"></span>

在 Linux x86-64 或搭載 Apple Silicon 的 macOS 上使用安裝程式。在 Intel Mac 上請[從原始碼建置](#source-installation)。在 Linux arm64 上請使用 [Docker](#docker) 或[從原始碼建置](#source-installation)。

控制器、執行器和 CLI 都是原生 Rust 程式。只有當你從原始碼建置 Garcon 時，才需要 Rust 和 Bun。

請另外安裝 Git 以及你打算使用的代理程式 CLI。在工作台推送需要 Git 2.29 或更新版本。若要使用 Pull Request，請安裝 GitHub CLI（`gh`）並完成身分驗證。請在執行 Garcon 的帳號下登入。將 `~/repos` 替換為存放你專案的現有目錄。

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
garcon-controller --project-base-dir ~/repos
```

安裝程式會選取最新的穩定套件，並將 `garcon-controller`、`garcon-executor` 和 `garcon-cli` 連結到 `~/.local/bin`。請把該目錄加入你的 shell 設定檔，供未來的工作階段使用。

安裝程式會使用 `curl` 和 `tar`。在 Linux 上，它會用 `ldd` 偵測 musl，預設使用 glibc，並用 `sha256sum` 驗證下載項目。在 Apple Silicon 上，它會選擇 `darwin-arm64` 並用系統的 `shasum` 驗證下載項目。在 macOS 上建議優先使用安裝程式，因為 Gatekeeper 可能會阻擋透過瀏覽器下載、未經 Apple 公證的二進位檔。

若要手動安裝，請下載[發行套件](https://github.com/cfal/garcon/releases)，讓其內容保持在同一個目錄中，並在解壓縮後的目錄中啟動 `bin/garcon-controller`。

控制器會在 `http://127.0.0.1:8080` 提供工作區服務，並預設將設定儲存在 `~/.garcon`。它會啟動旁邊的執行器來處理本機工作。接下來請繼續[帳號設定](/zh-tw/getting-started/#install-and-start)。

## 從原始碼安裝 {#source-installation}

安裝 Git、Bun、C 工具鏈、tar 和 [rustup](https://rustup.rs/)。程式碼庫會鎖定 Rust 工具鏈版本。請從同一個修訂版本建置網頁應用程式和原生二進位檔。

```sh
git clone https://github.com/cfal/garcon.git
cd garcon
bun run setup
bun run build
cargo build --locked --release -p garcon-controller -p garcon-executor -p garcon-cli
export PATH="$PWD/target/release:$PATH"
garcon-controller --project-base-dir ~/repos
```

在每一台要執行代理程式的機器上安裝代理程式 CLI 和專案工具鏈，並將它們的可執行檔放在服務帳號的 `PATH` 中。讓 `garcon-web.tar` 留在程式碼庫根目錄，並讓執行器與控制器放在相鄰位置。

## Docker {#docker}

Garcon 為 Linux amd64 和 arm64 發布 `ghcr.io/cfal/garcon:main`。映像中包含支援的代理程式 CLI、`garcon-cli`、Git、SSH 和 GitHub CLI。在 Garcon 的程式碼庫中，於 `docker-compose.yml` 旁建立 `.env`：

```dotenv
GARCON_IMAGE=ghcr.io/cfal/garcon:main
GARCON_PROJECT_DIR=/home/you/repos
```

```sh
docker compose pull garcon
docker compose up --no-build -d
```

已發布的映像使用 UID/GID 1000。專案目錄必須已經存在，且該帳號可以存取它。它在容器內會顯示為 `/projects`；在「新增聊天」中請使用這個容器內路徑，而不是主機路徑。

預設的主機繫結位址是回送位址。只有當你打算從另一台裝置存取時，才設定 `GARCON_HOST_ADDRESS=0.0.0.0`，並使用身分驗證和 HTTPS 保護連線。

## 工具鏈與資料保存 {#toolchains-and-persistence}

容器中的代理程式無法使用只安裝在主機上的執行環境。請在衍生的映像中加入語言工具。若需要不同的非 root UID/GID，請設定 `GARCON_UID` 和 `GARCON_GID` 在本機建置，並讓 `GARCON_IMAGE` 保持未設定。

Compose 會為控制器資料、代理程式原生設定與歷程記錄、Git 設定、技能和 SSH 狀態使用具名資料卷。`docker compose down` 會保留它們；`down -v` 則會刪除它們。請讓執行器的資料卷與控制器的資料卷分開，並為每個工作程序使用不同的 Compose 專案。

在執行環境中設定 Git 身分與 GitHub 存取權：

```sh
docker compose exec garcon git config --global user.name "Your Name"
docker compose exec garcon git config --global user.email "you@example.com"
docker compose exec garcon gh auth login
```

## 更新 {#updates}

[Linux x86-64 和搭載 Apple Silicon 之 macOS 的安裝程式](#linux-and-macos)會安裝最新的穩定版。若要試用滾動發布的 [Canary 發行前版本](https://github.com/cfal/garcon/releases/tag/canary)，請執行

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh | sh -s -- --canary
```

Canary 的發行檔會被原地取代。請先備份，在每台機器上重新執行你所選通道的安裝程式，並重新啟動 Garcon。若要回到穩定版，請再次執行穩定版的安裝指令。

若要建立可重複的 Docker 部署，請將控制器和執行器都鎖定在相同的 `sha-<full commit SHA>` 映像標籤上，並一起升級和重新啟動；只有套件版本號相符並不能保證通訊協定相容。請參閱[備份與升級](/zh-tw/backups/)和[遠端執行器導入](/zh-tw/executors/connect/)。
