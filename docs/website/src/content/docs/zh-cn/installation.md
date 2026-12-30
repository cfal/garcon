---
title: "安装"
description: "在 Linux x86-64 或 Apple Silicon Mac 上通过安装包、源码或 Docker 安装 Garcon，准备项目挂载和智能体凭据，并保持控制器与工作进程构建版本一致。"
---

先安装控制器。只有在需要另一台机器的仓库、凭据或计算资源时才添加执行器。控制器和工作进程应运行相同的 Garcon 提交。

首次运行后，可以使用 systemd、macOS LaunchAgent 或 Windows 任务计划程序让 Garcon [在登录时自动启动](/zh-cn/services/)。

## Linux 和 macOS {#linux-and-macos}

<span id="linux-x86-64"></span>

在 Linux x86-64 或搭载 Apple Silicon 的 macOS 上使用安装器。在 Intel Mac 上请[从源码构建](#source-installation)。在 Linux arm64 上请使用 [Docker](#docker) 或[从源码构建](#source-installation)。

控制器、执行器和 CLI 都是原生 Rust 程序。只有从源码构建 Garcon 时才需要 Rust 和 Bun。

请单独安装 Git 和你计划使用的智能体 CLI。工作台的推送功能需要 Git 2.29 或更高版本。使用拉取请求需要安装并登录 GitHub CLI（`gh`）。请以运行 Garcon 的那个账号身份登录。将 `~/repos` 替换为包含你项目的现有目录。

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
garcon-controller --project-base-dir ~/repos
```

安装器会选择最新的稳定版套件，并将 `garcon-controller`、`garcon-executor` 和 `garcon-cli` 链接到 `~/.local/bin`。请将该目录添加到你的 shell 配置文件（如 `.zshrc` 或 `.bashrc`）的 `PATH` 中，以便在后续会话中使用。

安装器使用 `curl` 和 `tar`。在 Linux 上，它通过 `ldd` 检测 musl，默认使用 glibc，并用 `sha256sum` 验证下载文件。在 Apple Silicon 上，它选择 `darwin-arm64` 并使用系统自带的 `shasum` 验证下载文件。在 macOS 上建议优先使用安装器，因为 Gatekeeper 可能会拦截通过浏览器下载的未经 Apple 公证的二进制文件。

如需手动安装，请下载[发布套件](https://github.com/cfal/garcon/releases)，保留解压后的完整目录结构，并从解压后的目录启动 `bin/garcon-controller`。

控制器在 `http://127.0.0.1:8080` 提供工作区服务，默认将配置存储在 `~/.garcon` 中。它会启动同目录下的执行器来处理本地工作。接下来请继续完成[账号设置](/zh-cn/getting-started/#install-and-start)。

## 从源码安装 {#source-installation}

安装 Git、Bun、C 工具链、tar 和 [rustup](https://rustup.rs/)。代码仓库已固定 Rust 工具链版本。请从同一个修订版本构建 Web 应用和原生二进制文件。

```sh
git clone https://github.com/cfal/garcon.git
cd garcon
bun run setup
bun run build
cargo build --locked --release -p garcon-controller -p garcon-executor -p garcon-cli
export PATH="$PWD/target/release:$PATH"
garcon-controller --project-base-dir ~/repos
```

在每台将要运行智能体 CLI 和项目工具链的机器上安装它们，并将其可执行文件放到服务账号的 `PATH` 中。将 `garcon-web.tar` 放在代码仓库根目录，并将执行器与控制器放在同一目录下。

## Docker {#docker}

Garcon 为 Linux amd64 和 arm64 发布 `ghcr.io/cfal/garcon:main` 镜像。该镜像包含受支持的智能体 CLI、`garcon-cli`、Git、SSH 和 GitHub CLI。在 Garcon 检出目录中，于 `docker-compose.yml` 旁边创建 `.env` 文件：

```dotenv
GARCON_IMAGE=ghcr.io/cfal/garcon:main
GARCON_PROJECT_DIR=/home/you/repos
```

```sh
docker compose pull garcon
docker compose up --no-build -d
```

发布的镜像使用 UID/GID 1000。项目目录必须已经存在，且该账号可以访问。它在容器内显示为 `/projects`；在新建聊天中请使用这个容器内路径，而不是宿主机路径。

默认的宿主机绑定地址是回环地址。只有当你确实需要从其他设备访问时，才设置 `GARCON_HOST_ADDRESS=0.0.0.0`，并使用身份验证和 HTTPS 保护连接。

## 工具链与持久化 {#toolchains-and-persistence}

容器内的智能体无法使用只安装在宿主机上的运行时。请通过派生镜像添加语言工具。如果需要使用非 root 的特定 UID/GID，请在本地构建时设置 `GARCON_UID` 和 `GARCON_GID`，并保持 `GARCON_IMAGE` 不设置。

Compose 使用命名卷保存控制器数据、智能体原生设置与历史记录、Git 配置、技能和 SSH 状态。`docker compose down` 会保留这些卷；`down -v` 会删除它们。请将执行器的卷与控制器的卷分开，并为每个工作进程使用独立的 Compose 项目。

在运行环境中配置 Git 身份和 GitHub 访问权限：

```sh
docker compose exec garcon git config --global user.name "Your Name"
docker compose exec garcon git config --global user.email "you@example.com"
docker compose exec garcon gh auth login
```

## 更新 {#updates}

[Linux x86-64 和 Apple Silicon Mac 安装器](#linux-and-macos)安装的是最新稳定版。要试用滚动更新的 [Canary 预发布版](https://github.com/cfal/garcon/releases/tag/canary)，请运行：

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh | sh -s -- --canary
```

Canary 资源会被原地替换。请先备份，在每台机器上重新运行你所选渠道的安装器，并重启 Garcon。重新运行稳定版命令即可切回稳定版。

对于需要可重复部署的 Docker 环境，请将控制器和执行器都固定到同一个 `sha-<full commit SHA>` 镜像标签。请将它们一起升级和重启；仅靠包版本号一致并不能保证协议兼容。请参阅[备份与升级](/zh-cn/backups/)和[远程执行器接入](/zh-cn/executors/connect/)。
