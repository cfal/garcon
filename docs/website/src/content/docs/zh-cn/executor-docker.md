---
title: "Docker 工作进程"
description: "运行具有独立持久化状态的 Garcon 执行器容器，配置两种连接方向之一，并验证它就绪。"
---

控制器和每一个工作进程请使用同一个镜像修订版本。独立的 `docker-compose.executor.yml` 要求 Docker Compose 2.30 或更高版本，并将工作进程的卷与控制器的数据卷分开保存。

## 准备主动连接的工作进程 {#prepare-a-dialing-worker}

这套步骤需要工作进程能访问到一个 [HTTPS 反向代理](/zh-cn/deployment/#reverse-proxy)。请把两条 WebSocket 连接都转发到控制器。在控制器的 `.env` 中设置外部 HTTPS URL，把示例主机名换成你自己的。

```dotenv
GARCON_PUBLIC_URL=https://garcon.example.com
```

如果不设置这一项，容器里的通配符监听器会在控制器端口上对外公布 `ws://127.0.0.1`。而从工作进程的角度看，那个地址指向的是工作进程自己，不是控制器。

生成连接 URL 之前，请先重建控制器容器。在控制器检出目录中运行：

```sh
docker compose up --no-build -d garcon
docker compose exec garcon garcon-cli executor create \
  --label 'Build machine' --direction executor-connects
```

下文出现的所有 `<executor-id>` 都替换成返回的 UUID（不要带尖括号）。在不把内容打印到屏幕的前提下，把连接凭据导出到一个新建的私有环境文件里：

```sh
(
  set -euC
  umask 077
  printf 'GARCON_CONTROLLER_URL=' > executor.env
  docker compose exec -T garcon garcon-cli executor connection <executor-id> >> executor.env
)
```

请将该文件安全地传到工作进程所在的主机，并设置为仅文件所有者可访问。不要让它进入版本控制或常规日志。如果想使用检出目录之外的私有文件路径，请设置 `GARCON_EXECUTOR_ENV_FILE`。容器管理员仍然可以查看环境变量中的密钥；这样做并不会对容器管理员隔离该凭据。

在工作进程所在主机上，准备一份包含该 Compose 文件的检出目录，并配置 `.env`：

```dotenv
GARCON_IMAGE=ghcr.io/cfal/garcon:main
GARCON_PROJECT_DIR=/home/you/repos
```

启动容器之前，请确认工作进程能连通代理并信任它的 TLS 证书。为了部署可重复，请使用相匹配且固定版本的 `sha-<full commit SHA>` 镜像。项目目录必须允许 UID/GID 1000 访问，并且在容器内显示为 `/projects`。

```sh
docker compose -p garcon-worker -f docker-compose.executor.yml pull executor
docker compose -p garcon-worker -f docker-compose.executor.yml up --no-build -d
```

不要把这份文件与控制器的 Compose 文件合并使用。每个独立的工作进程请使用不同的 Compose 项目名。这套独立配置不会对外映射发布任何端口，因为这个工作进程是主动向外发起连接的。

## 运行监听连接的工作进程 {#run-a-listening-worker}

在 Compose 文件旁边创建一个 `executor-listen.yml`。请移除主动连接时的凭据来源配置，而不是同时配置两个方向的连接：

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

请限制入站流量，只允许控制器访问这个端口。让 TLS 文件能被容器内非 root 账号读取，同时保持私钥文件的私有权限。在此模式下，每条 docker compose 命令都要同时带上这两个 Compose 文件：

```sh
docker compose -p garcon-worker -f docker-compose.executor.yml -f executor-listen.yml up --no-build -d
```

把监听器 URL 显示到一个新建的私有文件里，而不是直接打印到终端屏幕上：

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

安全地把该文件传输给控制器操作者，然后在控制器主机上注册它：

```sh
docker compose exec -T garcon garcon-cli executor create \
  --label 'Listening worker' --direction controller-connects \
  --connection-url - < "$HOME/.config/garcon-onboarding/listener-connection.txt"
```

在受保护的 TLS 代理后面，请把两个 TLS 标志换成 `--no-tls`，把后端主机的端口绑定限制为只对代理可达，并对外公布外部的 `wss:` URL。证书续期后请重启工作进程。

## 验证与授权 {#verify-and-authorize}

在控制器上执行：

```sh
docker compose exec garcon garcon-cli executor wait <executor-id> --ready --timeout 60
```

把需要的 API 配置分配给该执行器，并在工作进程上完成智能体的原生登录。测试浏览 `/projects` 目录，然后跑一个无害的小任务。除非容器内的进程确实需要通过 CLI 控制 Garcon，否则请让工作进程的 [CLI 规则](/zh-cn/executors/connect/#cli-grants)保持**关闭**。**允许管理执行器**是另外一个独立的开关。

## 持久化与升级 {#persist-and-upgrade}

工作进程的状态保存在其私有卷里的 `/home/garcon/.garcon/executor` 目录下。智能体原生状态、SSH、Git 和技能使用各自独立的工作进程卷。重建容器镜像会保留这些数据卷；而删除数据卷就会把里面的内容一起删掉。请通过派生镜像添加项目所需的语言运行时，因为宿主机上安装的工具在容器内部无法使用。

请用与控制器相同的选定修订版本拉取镜像并重建工作进程。恢复工作之前，请先检查就绪状态和批量数据连接健康状况。不要指望通过重启来恢复正在进行的轮次或尚未送达的写操作回复。
