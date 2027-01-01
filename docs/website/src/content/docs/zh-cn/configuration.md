---
title: "服务器配置"
description: "查询 Garcon 服务器和执行器选项、环境变量、存储位置选择器、TLS 标志以及配置优先级。"
---

显式命令行标志优先于非空的环境变量，非空环境变量优先于默认值。相对的配置根目录会基于进程的工作目录解析。以下示例假定二进制文件已在你的 `PATH` 中。

## 控制器选项 {#controller-options}

```sh
garcon-controller --port 8080 --bind-address 127.0.0.1 \
  --project-base-dir /srv/repos
```

| 标志 | 环境变量 | 作用 |
| --- | --- | --- |
| `--port` | `GARCON_PORT` | 监听端口；设为 `0` 表示自动选择一个可用端口 |
| `--bind-address` | `GARCON_BIND_ADDRESS` | 监听网络接口；默认为回环地址 |
| `--base-path` | `GARCON_BASE_PATH` | 界面、API 和 WebSocket 的运行时挂载路径 |
| `--public-url` | `GARCON_PUBLIC_URL` | 用于接入和分享元数据的外部 HTTP(S) 基础 URL |
| `--with-local-executor`、`--without-local-executor` | `GARCON_LOCAL_EXECUTOR` | 默认启动受托管的本地工作进程，或禁用它只使用远程执行 |
| `--executor-binary` | `GARCON_EXECUTOR_BINARY` | 本地工作进程的二进制文件路径，默认取控制器旁边的可执行文件 |
| 仅环境变量 | `GARCON_MAX_SESSIONS` | 本地和远程执行器共享的会话总数上限。默认 50。用 `0` 表示不限数量。工作流步骤会等待空闲容量。 |
| `--disable-auth` | `GARCON_DISABLE_AUTH` | 关闭登录和初始账号设置。任何能访问服务器的人都会获得完全访问权限 |
| `--trust-proxy` | `GARCON_TRUST_PROXY` | 在[受信任的代理](/zh-cn/deployment/#reverse-proxy)之后使用转发头中的客户端地址做限流 |
| `--config-dir` | `GARCON_CONFIG_DIR` | 配置根目录，默认 `~/.garcon` |
| `--workspace` | `GARCON_WORKSPACE` | 配置根目录下命名的工作区 |
| `--workspace-dir` | `GARCON_WORKSPACE_DIR` | 显式指定控制器工作区目录 |
| `--project-base-dir` | `GARCON_PROJECT_BASE_DIR` | 文件系统访问边界 |

完整选项列表请查看所安装版本的 `garcon-controller --help`。更改基础路径只需要重启，不需要重新构建静态资源。它的公开 URL 必须使用相同的路径。工作区选择器只配置控制器的存储位置，不影响 CLI 的发现规则或工作进程状态。

## 执行器选项 {#executor-options}

使用 `garcon-executor` 启动。遵循相同的配置根目录约定，并显式传入 `--project-base-dir`。选择一种连接方向：用 `GARCON_CONTROLLER_URL` 环境变量凭据向外主动连接，或用 `--listen <port>` 让工作进程监听端口。

| 选项 | 用途 |
| --- | --- |
| `GARCON_CONTROLLER_URL` | 完整的私有控制器连接 URL；不能作为命令行参数传入 |
| `--listen` | 工作进程监听的端口 |
| `--bind-address` | 监听工作进程绑定的网络接口 |
| `--tls-cert`、`--tls-private-key` | 直接在监听器上启用 TLS 时两个都必须提供 |
| `--no-tls` | 显式使用不加密的明文外层传输，仅用于受保护代理或私有网络部署 |
| `--allow-unverified-tls` | 为主动连接的工作进程关闭外层证书验证；请优先使用正确且受信任的证书 |
| `--advertise-url` / `GARCON_EXECUTOR_ADVERTISE_URL` | 完整的工作进程公开端点地址；不会为监听器开启 TLS |

不要把 TLS 证书文件与 `--no-tls` 一起使用。主动连接的工作进程在 `wss:` 的控制器 URL 下会拒绝 `--no-tls`。所有连接仍然必须使用 Noise 身份验证。编写服务定义之前，请先阅读[连接操作步骤](/zh-cn/executors/connect/)。

## 原生可执行文件与环境变量 {#native-executables-and-environment}

| 环境变量 | 对应的集成 |
| --- | --- |
| `CLAUDE_BINARY` | Claude Code 可执行文件路径 |
| `GARCON_CODEX_CLI` | Codex 可执行文件路径 |
| `GARCON_ANTIGRAVITY_BINARY` | Google Antigravity CLI 路径。如果包装程序拦截了 ACP 命令，请指定执行器上 `agy` 的绝对路径。 |
| `GARCON_ANTIGRAVITY_AUTH_METHOD` | `oauth-personal`、`gemini-api-key` 或 `agent-platform`（`oauth-personal` 同时涵盖企业账号） |
| `GEMINI_API_KEY` | Antigravity 使用的 API 密钥 |
| `GARCON_CURSOR_BINARY` | Cursor Agent 可执行文件路径 |
| `CURSOR_API_KEY` | Cursor 原生 API 密钥 |
| `AMP_BINARY` | Amp 可执行文件路径 |
| `FACTORY_BINARY` | Factory Droid 可执行文件路径 |
| `GARCON_FX_BINARY` | 所选执行器上的 Vercel fx 可执行文件路径 |
| `GARCON_PI_BINARY`、`PI_BINARY` | Pi 可执行文件路径 |
| `PI_CODING_AGENT_DIR` | Pi 配置和数据目录，默认 `~/.pi/agent` |
| `PI_CODING_AGENT_SESSION_DIR` | Pi 原生会话目录 |
| `GARCON_TERMINAL_SHELL` | 终端使用的 Shell |

请把这些变量设置在运行智能体的机器或容器上。它们不会通过控制器去配置另一台执行器。提供商配置和智能体原生登录有各自独立的归属；请参阅[跨机器的凭据](/zh-cn/executors/providers/)。

## CLI 发现规则 {#cli-discovery}

`--config-dir` 选择本地配置根目录。`--runtime controller|executor|auto` 选择经过身份验证的本地角色。`--executor local|<uuid>` 通过该来源角色选择执行目标。执行器 ID 既不是运行时角色选择器，也不是远程 HTTP URL。

当两个角色都有本地端点时，请显式指定其中一个。端点路径和自动选择规则请参阅 [CLI 连接规则](/zh-cn/cli-reference/#connection-rules)。

## 浏览器偏好设置 {#browser-preferences}

界面和快捷键偏好保存在浏览器本地。提供商、自动化、执行器分配和其他服务器设置，则根据类型由控制器的工作区或配置存储共享保存。请参阅[设置参考](/zh-cn/settings/)，不要尝试把界面偏好写进服务器启动标志里。
