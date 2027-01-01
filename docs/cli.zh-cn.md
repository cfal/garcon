---
title: CLI 参考
description: 控制器、执行器和 garcon-cli 的选项、命令语法与示例。
---

`garcon-cli` 通过一个已经在运行的服务器来控制普通的 Garcon 聊天。从 CLI 启动或恢复的聊天在 SPA 界面中保持可见，带有工具调用、权限请求、对话记录、队列和停止控件。在 CLI 启动的轮次中，脚本也可以请求审批。只有使用浏览器的人才能决定。启用身份验证后，必须先登录。

示例按名称直接使用原生二进制文件：`garcon-controller`、`garcon-executor` 和 `garcon-cli`。发布版套件把它们放在 `bin/` 中；在源码检出目录中运行 `bun run rust:build` 会把它们放到 `target/release/` 下。它们的运行都不需要 Bun。`garcon-controller` 会把同目录下的 `garcon-executor` 作为自己的本地执行器运行；同一个二进制文件也可以作为远程工作进程使用。

## Python 求值器 {#python-evaluator}

即使禁用了本地执行器，控制器仍然会执行[工作流](workflow-engine.md)。发起请求的聊天所在执行器负责执行[聊天脚本](garcon-script.md)和信号生产者脚本。求值器内置于这两种宿主程序中，包括[独立 Linux 执行器](executor/static-linux.md)。你不需要安装单独的求值器或系统 Python。

在每一轮执行中，宿主程序都会启动一份全新且隔离的自身可执行文件副本，只传入一个私有参数 `--script-worker`。Garcon 通过私有的标准输入传入请求，并从标准输出读取回复。这个模式请留给 Garcon 自己使用。运行 `garcon-controller --licenses` 或 `garcon-executor --licenses` 可以查看第三方许可声明。

如果求值功能不可用，请检查受影响宿主程序的可执行文件校验和与文件权限。确认该服务能够启动自己的可执行文件并应用进程隔离。修复后请重启受影响的宿主程序，以便重新执行探测。对于聊天脚本和信号，还要检查执行器的就绪状态和批量数据连接。重试之前请先审查任何影响未知的操作。

## 服务器配置 {#server-configuration}

```bash
garcon-controller --port 8080 --bind-address 127.0.0.1 \
  --project-base-dir /path/to/repos
```

常用选项和环境变量：

- `GARCON_PORT` / `--port`：监听端口。使用 `0` 可指定随机端口。
- `GARCON_BIND_ADDRESS` / `--bind-address`：服务器绑定地址。
- `GARCON_BASE_PATH` / `--base-path`：Web 应用、API 和 WebSocket 的 URL 挂载路径。默认为站点根路径；修改后需要重启，不需要重新构建。
- `GARCON_PUBLIC_URL` / `--public-url`：用于执行器接入和分享页面元数据的外部 HTTP(S) 基础 URL。它的路径部分必须与配置的基础路径一致。
- `GARCON_LOCAL_EXECUTOR` / `--with-local-executor`、`--without-local-executor`：控制器是否把本地执行器作为受托管的 `garcon-executor` 子进程运行（默认开启）。关闭时，本地执行器会显示为不可用，聊天只能在远程执行器上运行。
- `GARCON_EXECUTOR_BINARY` / `--executor-binary`：本地工作进程的二进制文件（默认使用控制器旁边的 `garcon-executor`；不搜索 `PATH`）。二进制文件缺失会导致启动失败。
- `GARCON_MAX_SESSIONS` 设置控制器范围内跨本地和远程执行器的会话总数上限。默认是 50。设为 `0` 表示不限制会话数。只有[工作流步骤](workflow-engine.md#session-capacity)需要启动新智能体会话时才会等待。恢复已有会话不受此限制。
- `GARCON_TRUST_PROXY` / `--trust-proxy`：在限流时使用 `X-Forwarded-For` 和 `X-Real-IP` 作为客户端地址。只应在会覆盖这些请求头的代理后面开启它。
- `GARCON_CONFIG_DIR` / `--config-dir`：基础配置目录。默认使用来自 `HOME` 的 `~/.garcon`；Windows 使用 `%USERPROFILE%\.garcon` 并忽略 `HOME`。
- `GARCON_WORKSPACE` / `--workspace`：配置目录下的命名工作区。
- `GARCON_WORKSPACE_DIR` / `--workspace-dir`：显式指定的工作区目录。
- `GARCON_PROJECT_BASE_DIR` / `--project-base-dir`：文件系统访问边界。
- `GARCON_TERMINAL_SHELL`：终端会话使用的 Shell。
- `CLAUDE_BINARY`、`AMP_BINARY`、`FACTORY_BINARY`：原生 CLI 路径覆盖。
- `GARCON_CODEX_CLI`：此执行器上的 Codex 可执行文件，包括设备登录使用的可执行文件。默认为服务 `PATH` 中的 `codex`（Windows 上为 `codex.exe`）。App-server 要求 Codex 0.180.0 或更高版本。
- `GARCON_CURSOR_BINARY`：Cursor Agent CLI 路径覆盖。
- `GARCON_FX_BINARY`：所选执行器上的 Vercel fx 编码智能体 CLI 路径覆盖。默认为 `PATH` 中的 `fx`。请参阅 [Vercel fx](fx.md)。
- `CURSOR_API_KEY`：用于原生会话的 Cursor Agent API 密钥。
- `GARCON_ANTIGRAVITY_BINARY`：Antigravity CLI（`agy`）路径覆盖；默认为 `PATH` 中的 `agy`。如果包装程序拦截了 ACP 命令，请将该变量设为执行器上 `agy` 可执行文件的绝对路径。
- `GARCON_ANTIGRAVITY_AUTH_METHOD`：Antigravity 登录方式：`oauth-personal`、`gemini-api-key` 或 `agent-platform`。设置了 `GEMINI_API_KEY` 时默认为 `gemini-api-key`，否则为 `oauth-personal`。不再支持 `oauth-business`；企业账号请使用 `oauth-personal`。
- `GEMINI_API_KEY`：用于 Antigravity 会话的 Gemini API 密钥。请参阅 [Antigravity](antigravity.md)。
- `GARCON_PI_BINARY` / `PI_BINARY`：此执行器上的 Pi 可执行文件。聊天、单次查询和模型发现都使用同一个覆盖路径，或者服务 `PATH` 中的 `pi`。参考 CLI 版本是 Pi 1.12.0；Garcon 不会自行安装 Pi SDK。
- `PI_CODING_AGENT_DIR`：Pi 在此执行器上的配置和数据目录（默认 `~/.pi/agent`）。
- `PI_CODING_AGENT_SESSION_DIR`：可选的会话目录单独覆盖项。

对于 Codex 和 Pi，如果只写可执行文件名，会使用 `PATH` 查找。像 `./tools/codex` 这样的相对路径，是相对于执行器服务的工作目录，而不是聊天项目目录或登录目录。

Pi 的包装脚本必须等 `pi --list-models` 运行结束后再退出。包装脚本和扩展应该在返回前结束它们启动的辅助进程。在 POSIX 系统上，Garcon 会停止 Pi 的进程组，但不会停止已经脱离该进程组的辅助进程。在 Windows 上，父进程退出后，Garcon 无法可靠地停止辅助进程。在任一平台上，如果有存活的辅助进程一直让 Pi 的标准输出或标准错误保持打开，都可能导致模型发现在 20 秒后超时。

运行 `garcon-controller --help` 查看完整的服务器选项列表。

显式命令行标志优先于环境变量；非空的环境变量值优先于默认值。控制器、执行器和 CLI 共用 `--config-dir` / `GARCON_CONFIG_DIR`，默认是 `~/.garcon`。相对路径根目录会基于进程的工作目录解析。工作区选项只配置控制器的存储位置，不影响 CLI 的发现规则或执行器的存储位置。

## 路径前缀部署 {#path-prefix-deployments}

同一个预构建应用可以运行在 `/`、`/garcon/` 或 `/tools/garcon/` 这样的嵌套挂载路径下。在启动时配置控制器：

```bash
garcon-controller --base-path /tools/garcon \
  --public-url https://garcon.example.com/tools/garcon/
```

前缀必须以 `/` 开头，只能包含未经转义的字母、数字、点号、连字符、下划线、波浪号和 `/` 分隔符。空路径段和点路径段会被拒绝。末尾的单个斜杠会被规范化；`/` 表示根挂载路径。不带末尾斜杠的挂载地址会重定向到带末尾斜杠的地址，并保留查询参数。访问配置挂载路径之外的请求会返回 404。

生产构建必须通过 Garcon 提供，而不是通过 `vite preview` 或通用静态服务器：Garcon 会在 HTML 引导代码中注入运行时挂载路径。带哈希指纹的静态资源原样提供。

反向代理必须保留前缀，并为 `/ws` 和 `/ws/browser-preview` 同时转发 WebSocket 升级请求和子协议。请允许每个正在访问的客户端建立两个并发连接。如果聊天正常但浏览器预览一直重连，请检查第二条路由及其升级请求头。不要把请求头写进访问日志，因为其中携带了身份验证信息和一次性票据。

例如，在 nginx 中配置 `location /tools/garcon/` 并配合 `proxy_pass http://127.0.0.1:8080`（末尾不带斜杠）会原样转发原始路径。不要剥离前缀或改写响应正文。转发头永远不会决定挂载路径。当 TLS 在上游终止时，请使用 `--public-url` 配置外部协议和主机名。

挂载路径只影响公开的 HTTP 和 WebSocket，不影响私有的 CLI 端点。执行器的私有 CLI 网关和独立监听器保持不变。部署方案假定每台服务器/站点源只有一个 Garcon 实例；URL 前缀并不会隔离浏览器存储。把现有安装迁移到另一个前缀下时，请先关闭它的标签页，清除旧的 Service Worker 注册信息和站点数据后再重新打开。这同时也会清除浏览器本地的偏好设置和草稿，但不会清除服务器端的聊天。

## 执行器连接 {#executor-connections}

在配置了反向代理的控制器上，设置 `--base-path /garcon` 和 `--public-url https://controller.example.com/garcon/`（或对应的环境变量）。命令行标志优先；生成 `wss://controller.example.com/garcon/executor/<id>` 时会保留基础路径。未做配置时，已验证的管理请求所带的有效 `Host` 头和实际的 HTTP(S) 协议会提供一个尽力而为的建议值。不使用转发头。这无法推断外部 TLS 终止或代理路径重写规则，这些必须显式配置。手动保存的执行器完整 URL 会覆盖生成的默认值。不会生成示例 URL。对于不可用的地址，或未显式允许不使用 TLS 的 `ws://` 地址，复制按钮会被禁用。更改公开基础地址不会轮换执行器密钥。TLS 策略的编辑会保留继承来的公开 URL。在连接配置的 PATCH 请求中，省略 `connectionUrl` 表示保留当前地址和密钥；显式给出 URL 表示设置覆盖值。更改连接方向时必须显式提供 URL。

可以从“执行器”对话框或下面的 CLI 管理命令添加执行器。对于主动连接到控制器的执行器，通过 `GARCON_CONTROLLER_URL` 提供完整的生成 URL。请使用私有的服务环境文件或密钥管理器，不要把明文赋值写进 shell 历史记录。例如，把一个权限为 0600 的文件读入环境变量：

```bash
GARCON_CONTROLLER_URL="$(cat /private/controller-connection-url)" \
garcon-executor \
  --config-dir "$HOME/.garcon" --project-base-dir /path/to/repos
```

该值是一个 `wss://...#secret=...` 形式的 URL。不再接受 `--connect` 参数。工作进程会在运行时启动之前读取并移除这个变量，并把它从提供商子进程和 PTY 子进程的环境变量中排除。PTY 会显式收到一个空值变量，因为它们的原生启动器会继承在其环境覆盖项中被省略的变量。初始环境仍然可能被特权进程查看或被诊断工具保留下来。

对于主动连接工作进程的控制器，请启动一个 TLS 监听器：

```bash
garcon-executor --listen 19781 --bind-address 0.0.0.0 \
  --tls-cert /private/fullchain.pem --tls-private-key /private/key.pem \
  --config-dir "$HOME/.garcon" \
  --project-base-dir /path/to/repos
```

也可以在带有访问控制的 TLS 代理后面，或者在受信任的私有网络上，用 `--no-tls` 代替两个 TLS 标志。切勿混用这两种模式。证书/密钥对不完整、不可读、无效或不匹配都会导致启动失败。证书在启动时加载；更换了证书文件后需要重启工作进程才会加载新文件。

`--advertise-url wss://worker.example.com/executor` 设置完整的公开端点地址；它优先于 `GARCON_EXECUTOR_ADVERTISE_URL`，并且不会改变监听器的 TLS 设置。代理路径和查询字符串都会保留。常规启动输出不包含任何密钥。如需手动查看现有的监听器凭据，然后粘贴到编辑器中：

```bash
garcon-executor connection-url --config-dir "$HOME/.garcon" \
  --advertise-url wss://worker.example.com/executor
```

这个命令既不启动工作进程，也不创建或轮换凭据。它的标准输出包含敏感信息。请把通配符绑定地址替换为可访问的主机名。要显示 `ws:` 形式的 URL，必须带上 `--no-tls`；同样地，主动连接的工作进程面对 `ws:` 的控制器 URL 也需要 `--no-tls`，而面对 `wss:` 的控制器 URL 时会拒绝这个标志。

一个控制器和一个执行器可以在同一个配置根目录下同时运行。每个角色持有自己的租约；两个控制器或两个工作进程不能共享同一角色的存储。控制器的工作区数据和工作进程数据分开保存，因此切换角色不会覆盖任何一方。工作进程凭据和提供商数据存放在 `<config-dir>/executor` 下；这个目录保留给执行器存储使用，不是控制器的工作区。相互独立的工作进程请使用不同的根目录。已有的默认工作进程存储位置不变。要把旧的 `--workspace-dir /root/executor` 换成 `--config-dir /root`，而不是 `--config-dir /root/executor`。对于自定义的数据目录，请在工作进程停止运行时把里面的内容移到新根目录下的 `executor` 目录中。

在控制器上通过**设置 > 服务器 > 执行器**配置执行器的 CLI 规则。每一行远程执行器上的**权限**链接会打开它的 Garcon Script 规则和 CLI 规则。新工作进程的内置默认设置是 CLI 规则为关闭，同一设置页中的**默认设置**则决定新执行器会获得什么规则。只读允许聊天元数据、对话记录、工单读取和定时计划读取。特权允许除工作区维护以外的所有操作，并关闭执行器管理。管理允许所有操作。自定义把每项操作设为允许或拒绝。Garcon Script 和 CLI 的范围独立选择。**仅此执行器**把操作目标、列表和搜索限制在经过身份验证的来源执行器上。**按 ID 直接访问其他执行器**额外允许任意执行器（包括本地执行器）上的已知聊天 ID 或执行器 ID。**所有执行器及共享搜索**还覆盖跨执行器的列表和搜索以及共享定时计划。本地执行器使用控制器的私有操作员 CLI，没有远程规则或“允许管理执行器”开关。之后，该工作进程上的普通 shell 就可以使用同一个根目录，无需运行时 UUID：

```bash
GARCON_CONFIG_DIR="$HOME/.garcon" garcon-cli list agents
# Explicit flags override the environment:
garcon-cli --config-dir "$HOME/.garcon" --runtime executor list agents
```

**允许管理执行器**是一个独立的开关，默认关闭。当 CLI 规则为关闭时，它没有任何效果。管理权限意味着把执行器配置、连接凭据，以及把现有提供商配置分配到本地或其他执行器的权力托付给工作进程的操作系统账号。它不能更改 CLI 或 Garcon Script 授权。禁用其中任一授权都会取消旧的 CLI 授权租约，但不会停止工作进程或正在运行的智能体。已下发给工作进程的提供商凭据，无法通过撤销分配而收回。

工作进程启动的终端和提供商子进程会继承配置根目录和 `GARCON_RUNTIME=executor`。普通 shell 默认使用下面介绍的自动选择方式。一项授权作用于整个工作进程操作系统账号，而不是某个具体的聊天或脚本。一个拥有适当授权且范围设为所有执行器的账号，可以在其他主机上运行智能体并回答提供商权限请求。提供商自身的沙箱可以独立拒绝访问本地 CLI 端点。

每个执行器连接在 `ws:` 和 `wss:` 上都要求使用 [Noise NNpsk0 加密](./executor/transport.md)。`garcon-link` 中的 Rust `noise_ws` 模块在每次重连时协商新的密钥。Garcon 会先验证新连接的身份，再交换应用数据。没有明文回退。请一起升级控制器和所有工作进程。测试向量、互操作性测试和集成测试都不能替代安全审计。

远程执行器会使用两个套接字连接到完全相同的已配置 URL：主控制连接和从属的批量数据连接。代理必须允许两个并发升级。批量数据连接丢失不会停止原生轮次，也不会把健康的主连接标为离线。执行器列表中的 `BULK` 列和详情面板会单独报告批量数据连接状态。文件内容、大多数 Git 操作、历史记录导入以及大型 CLI 操作，会在各自原有截止时间之内最多等待批量数据连接 20 秒；它们绝不会回退到本地执行器或主连接。CLI 上下文、轮次回执、停止和权限审批决定保留在主连接上，编码后的 RPC 上限为 64 KiB。超长的成功回执输出会被截断为尾部内容并附带提示和 `completeness: best-effort`；最终状态和保留的对话记录保持完整。其他转发操作保留各自 1 MiB 请求和 8 MiB 回复的限制。无法送达的写操作回复仍属于未知结果，不是重试的许可。请参阅[执行器传输协议](./executor/transport.md)。

WSS 证书验证默认开启。出站连接的执行器编辑器中的**允许未经验证的 TLS 证书**选项，或主动连接的工作进程上的 `--allow-unverified-tls`，只显式关闭外层证书验证。Noise 仍然要求共享密钥。非 TLS 连接需要另外勾选复选框**允许不使用 TLS 的连接（ws://）**，或使用 `--no-tls` 标志。没有外层 TLS 时，HTTP 元数据和流量时间特征仍然可见；Noise 保护的是执行负载，不是浏览器界面或其他 HTTP 路由。

请一起升级控制器和工作进程。执行器配置和管理负载现在使用 `noTls`，取代了 `allowInsecureDevelopment`；存储的执行器条目必须在启动前改用新字段。旧的启动标志会被拒绝，不会当作别名处理。通用的控制器 HTTP TLS 配置不变。

连接 URL 就是凭据。其中的 `#secret` 片段在连接执行端点之前会被移除，绝不会放在升级的 HTTP 请求头、查询参数或 WebSocket 子协议中发送。经过身份验证的管理 API 仍然携带完整描述符；请用 HTTPS 或受信任的私有网络保护浏览器到控制器的访问。请妥善保密 URL：剪贴板内容、shell 历史记录、进程参数和捕获的接入日志都可能在本地泄露它。存储的监听器凭据和控制器执行器配置文件需要设置私有文件权限。每个执行器请使用独立的随机 32 字节密钥；不支持人工选择的密码。发生入侵时，先限制网络访问并撤销工作区 CLI 访问权限。禁用执行器或更改其连接要求处于空闲状态；必要时先停止原生工作，再禁用它并在两端替换凭据后才重新连接。请参阅[凭据撤销](./security.md#connection-credentials-and-revocation)。常规连接诊断和执行器列表响应不包含凭据。

## 执行器管理 {#executor-management}

`garcon-cli executor` 配置的是正在运行的控制器。它不会安装或启动工作进程。请用 `GARCON_CONTROLLER_URL` 或 `--listen <port>` 运行 `garcon-executor` 来启动工作进程。每个命令既可以直接通过控制器 HTTP 使用，也可以通过已授权的执行器网关使用。在对一次写操作做后续跟进时，请保持相同的显式 `--config-dir` 和 `--runtime` 选择器。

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

执行器 ID 是 UUID；名称不能用作选择器。新名称和重命名后的名称必须唯一（忽略大小写和首尾空白，且包括已禁用的执行器在内）；`Local` 是保留名称。已有的重复名称仍然可以读取，也可以重命名。`show`、`wait` 和提供商分配也接受 `local`。提供商分配使用一个确切的现有配置 ID；它不会创建配置、不接受 API 密钥，也不会改变原生登录状态。`list providers` 只列出指定执行器可用的提供商，而 `providers` 管理列表会显示所有现有配置及其分配的执行器 ID。

入站方向（工作进程连接控制器）的创建默认继承控制器的公开 URL。可选的 `--advertise-url` 提供一个可访问的、不含密钥的按执行器覆盖地址；字面量 `{executorId}` 会在保存前以原子方式展开，同时保留任意的代理路径和查询字符串。生成的 URL 不会被保存。通过 Web 监听器发来的请求在缺少配置时可以回退使用其验证过的 `Host` 作为建议值。私有 CLI 监听器的内部 HTTP 地址不是公开地址。转发的 CLI 请求没有公开的 `Host` 头：如果没有显式覆盖，无论是创建还是 `connection` 显示凭据，都要求在控制器上配置 `GARCON_PUBLIC_URL` / `--public-url`。否则它们会返回配置错误，而不是返回一个拼凑出来的地址。出站方向（控制器连接工作进程）的创建接收监听工作进程的完整带凭据 URL。CLI 只打印新的 ID；经过身份验证的创建 API 响应还包含供浏览器接入使用的敏感连接描述符。保存配置并不代表工作进程已就绪；请单独使用有超时的就绪等待。该等待会在原始超时时间内重试暂时的读取失败，但遇到授权丢失、控制器变更、回复格式异常，或执行器不存在/已禁用时就会停止。

`update` 接受名称或连接信息的修改。连接修改必须提供完整的 `--connection-url`、`--direction` 以及显式的 `--no-tls true|false`。`--allow-unverified-tls true|false` 只适用于出站 TLS。无论是禁用 TLS 还是仅禁用 TLS 证书验证，都不会关闭 Noise 身份验证。更改活跃执行器的连接器或删除它可能会因“正在使用中”冲突而失败；没有任何命令会强制停止工作。删除执行器会让已保存的引用变为不可用，但不会删除工作进程上的数据。

连接 URL 属于机密。`connection` 命令会直接显示一个 URL；`--output` 以原子方式写入一个新的私有文件，并拒绝覆盖已有文件。`--connection-url -` 从标准输入接受一个有长度限制的 UTF-8 URL，这样它就不必出现在进程参数中。请避免把显示出来的 URL 记录到智能体对话记录里。普通的 list/create/update 输出不包含凭据。分配提供商配置后，目标机器上后续执行的任务可能会收到其中的凭据。取消分配无法收回已下发的密钥。

远程调用方需要普通的工作区 CLI 访问权限才能获取隐去凭据的执行器列表，而管理操作和全局提供商分配列表需要单独的管理授权。请在**设置 > 服务器 > 执行器**下远程执行器的**权限**链接中更改 CLI 规则和“允许管理执行器”开关。在保存显式策略之前，旧版的授权标志只在控制器私有监听器上生效。调用方可以重命名自己的执行器，但更改连接配置、禁用它或删除它，都必须使用控制器或另一台已授权的执行器。新工作进程不能自行引导获取授权。

写操作请求不会被自动重试。发送之后出现的超时、CLI 中断、无效回复或服务器错误，都可能意味着保存已经成功。明确的参数校验失败和发送前拒绝会保留其原始错误。重试之前请先检查执行器和提供商分配状态，尤其是创建操作，因为每次请求都会生成新的 UUID。`--json` 只输出一个 JSON 结果；诊断信息输出到 stderr。按 Ctrl-C 会以退出码 130 退出，且不表示已回滚。离线目标仍然可以通过健康的来源进行配置。

## 执行目标 {#execution-targets}

`--executor local|<uuid>` 选择新聊天运行的执行器。它还限定 `list` 目录查询（工作区级提示词和脚本除外）和 `lookup-native-session` 的范围。省略它时保留已验证来源的默认值：通过控制器时默认是本地执行器，通过执行器网关时默认是该网关所在的执行器。目标选择只需要普通的工作区 CLI 访问权限，不需要管理授权。

```bash
garcon-cli executor list --json
garcon-cli list models --executor <executor-id> --agent codex --json
garcon-cli start-async --executor <executor-id> --cwd /srv/project \
  --agent codex --model <model-id> 'Review the changes'
garcon-cli --runtime executor start --executor local --cwd /srv/controller-project \
  --agent codex --model <model-id> 'Review the controller project'
garcon-cli lookup-native-session <native-session-id> --executor <executor-id>
```

`--runtime` 选择经过身份验证的来源角色；`--executor` 绝不会改变那个连接或其权限。模型/提供商解析和聊天创建使用同一个选定的目标。未知或不可用的目标会直接报错，不会回退到其他执行器。

跨执行器启动必须在目标执行器上指定显式的绝对 `--cwd`。CLI 原样发送它（包括 Windows 盘符路径和 UNC 路径）；它不会展开 `~`、规范化远程路径，也不会拿 CLI 自己的文件系统去核对。目标执行器负责验证自己的文件系统边界。同一来源的启动保留本地的目录校验和规范化处理，即使显式给出了 `--executor` 也是如此。

`resume`、`resume-async`、`fork` 以及所有其他针对已有聊天的命令都保留聊天已保存的执行器，并拒绝 `--executor`。选择目标不会移动聊天本身。

## 定时提示 {#scheduled-prompts}

`schedule` 管理的是与浏览器中**定时提示**相同的控制器管理的定义。它既可以通过控制器直连 HTTP 工作，也可以通过已授权的执行器网关工作，不需要执行器管理授权。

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

ID 是精确的定时计划 UUID，不是名称或聊天 ID。从 `list` 或 `show` 读取集合修订版本号；更新、启用、禁用和删除都必须显式提供它。创建操作接受可选的 `--expected-revision`，否则会在提交前读取一次基线版本号，然后只提交一次。修订版本号 0 是合法的。触发记录、错过运行的核对以及无关的修改也会推进集合修订版本号，因此发生冲突时必须重新读取并重新做出明确决定，而不是自动变基合并。即使是一次读取操作也可能触发错过运行的核对。

`--definition` 接受内联 JSON，或接受 `-` 表示从 CLI 所在主机的标准输入读取。对于私有的提示词文本，建议优先使用标准输入。两种输入都限制为不超过 256 KiB 的有效 UTF-8 JSON；编码后的写操作请求限制为不超过 512 KiB。未知字段会被拒绝。定义字段包括 `name`（可选）、`schedule`、`target` 和 `prompt`。`id`、`enabled`、`nextRunAt` 和 `createdAt` 等已存储记录字段不能传入。定义不是快照：更新操作替换的是单条定义，保留它的 ID、创建时间和暂停状态，而不是替换整个集合。

现有聊天的定义（请替换示例聊天 ID）：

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

以现有聊天为目标时，使用该聊天的执行器和当前已确认的工作目录，绝不会使用 CLI 的来源执行器。`busyBehavior` 是必填项：`queue` 表示进入普通的进程内本地排队输入，`skip` 表示跳过聊天忙碌时的这一次触发。如果队列末尾的输入目标是另一个智能体、执行器、文件夹或执行设置，该次定时触发会失败，但不会改变归属关系。纯字面文本和 Shell 目标会捕获智能体、所有权代次和模型。同一个聊天的编辑会保留这层防护；更改模式后需要有意地重新创建计划。字面空白字符和以斜杠开头的文本会原样保留，定时输入绝不会触发输入框应用命令。

一次性的新建 Shell 笔记聊天（请替换项目路径）：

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

新聊天目标要求显式提供 `executorId`（`local` 或一个执行器 UUID），即使请求是通过该执行器自己的网关发来的也一样。不会推断任何执行默认值。在构造其他目标之前，请先通过查询获取确切的提供商、智能体、模型和设置取值。`projectPath` 必须在目标主机上是绝对路径，即使目标是另一台执行器也一样。路径原样发送：不做本地 `realpath` 解析、不展开 `~`，也不由控制器解释工作进程的路径。创建或更新新聊天定义时，目标必须处于就绪状态，以便控制器验证执行模式、项目是否存在以及自动选择规则。读取、启用、禁用和删除不需要目标就绪；但来源网关如果已断开连接，仍然无法访问控制器，且绝不会回退到本地执行器。

时间必须是规范的、对齐到整分钟的 UTC 字符串，以 `:00.000Z` 结尾，且首次运行时间至少在控制器当前时间的下一分钟。重复间隔必须是 1 到 5,256,000（3,650 天）之间的整数分钟数；`endAtUtc` 为包含式截止时间或 null。更新操作要求提供完整且尚未过期的时间计划，对于已经逾期未运行的暂停任务也是如此。不接受相对日期、cron 表达式或时区规则。新定义默认以启用状态创建。暂停或删除只影响未来的触发，不影响已被认领、正在运行或已排队的工作。错过的触发和失败的派发不会重试。定义会持久保存；队列中的输入不会持久保存。

JSON 输出在标准输出上输出一个对象，诊断信息输出到 stderr。`list` 返回 `{revision, prompts}`；`show`、`create`、`update`、`enable`、`disable` 返回 `{revision, scheduledPrompt}`；`delete` 返回 `{revision, id, deleted:true}`。供人阅读的列表输出是表格；详细记录即使不加 `--json` 也使用 JSON。返回的新聊天记录在目标为本地执行器时省略 `executorId`；替换定义时仍必须显式写明 `"executorId":"local"`。`history` 返回 `{revision, retention:"controller-process", capacity:200, runLog}`，按最新在前排序。`--limit` 默认为 50，接受 1 到 200。日志只保留整个工作区最近 200 次派发结果，并在控制器重启时清空。它不是智能体完成任务的历史记录。按已删除的计划 ID 筛选是合法的；一次性计划在触发或错过之后就会消失。

写操作只提交一次。提交之后出现回复丢失、格式异常、超长或连接中断，都可能意味着写操作已经提交。重试前请先检查计划；新的修订版本号不是去重键。退出码：0 表示已确认成功，2 表示 CLI 输入无效，3 表示领域错误、传输错误、冲突或结果未知，130 表示被中断。

现有 API 即使是写操作也会返回完整快照。大型目录可能会超过网关的 8 MiB 回复上限：读取会失败，写操作结果会变为未知。客户端的 history 数量限制并不能减少网络传输的数据量。不提供立即运行、重新排序、附件、片段展开或持久历史记录功能。对话流内的 `<garcon-schedule>` 是同一个调度器上独立的当前聊天创建入口；CLI 管理功能不会给提示词文本添加动作包装。已发布的工作流计划会出现在 list 和 history 中，但只有经过身份验证的浏览器才能预览、登记、更新或重新启用它们的执行授权。从“工作流”对话框为已保存的工作流编排定时计划的功能暂未开放。CLI 的 create 和 update 不能写入以已发布工作流为目标的内容。仅限浏览器使用的 `POST /api/v1/scheduled-prompts/workflows/update-preview` 和 `PUT /api/v1/scheduled-prompts/workflows` 路由，会把计划迁移到更新的保存版本，并附带新的预览和审批确认。成功的工作流计划历史记录使用 `started-workflow` 和 `workflowRunId`。

## 工单 {#tickets}

工单归属于所选的 Garcon 工作区，独立于聊天和 Git。所有命令都使用经过身份验证的服务器 API；CLI 绝不会直接打开工单数据库或启动智能体。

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

`project` 是一个任意可编辑的字符串，不代表目录访问能力。创建时如果省略了项目，会根据 `--cwd` 或进程当前目录解析。普通 Git 工作树共享主仓库路径；非 Git 环境使用其规范化的文件夹路径。如果 Git 失败或无法识别主检出目录，默认值是规范化的 `--cwd` 或进程当前目录。显式传入 `--project` 会跳过文件系统查询。列表默认显示所有项目下未关闭的工单，而不是只看进程当前目录对应的工单。加上 `--include-closed` 或显式的 `--status closed` 才会包含已关闭的工单。

优先级取值是：`0` 紧急、`1` 高、`2` 普通（默认）、`3` 低。创建命令接受可重复传入的 `--label`、`--assignee chat:<id>|user:<ownerKey>|unassigned` 以及 `--parent-id G-n`。用户负责人仅限于当前已登录账号不可变的所有者键（最初是它的原始用户名）。更改登录名不会改变这些选择器。结构化负责人使用 `{ "kind": "user", "ownerKey": "original-name" }`；操作记录中的用户名只是历史标签。`update` 接受一个 JSON 补丁，包含标题、描述、项目、未关闭状态、优先级、标签、负责人或 `parentId`；使用 JSON 的 null 来清空负责人或父工单。只有 `close` 和 `reopen` 能从“已关闭”状态转入或转出。

在修改字段或执行工作流变更之前，请先读取当前修订版本号。追加评论不需要工单修订版本号，也不会推进它。认领操作以原子方式把工单分配给调用方（或指定的聊天），并将状态从“待处理”移到“进行中”；放弃认领只移除该调用方的负责人分配。两者都不是访问控制锁。`--from-chat` 同时记录经 HTTP 身份验证的调用方身份和声明的来源；它不能授予编辑某个聊天所发评论的权限。

智能体的工单命令在对话记录中每个命令产生一条简洁的通知，并带有在工作区中可点击的工单 ID。关联关系通知会同时写明两张工单和关联类型；列表通知会把传入的筛选条件以字面值列出。每条通知保留自己的来源地址，即使一条助手消息中包含多个命令也是如此。原生 `garcon-ticket-*-result` 信封在成功时携带 JSON `{data, context?}`，失败时携带 `{errorCode, message, context?}`。可选的 `context` 只包含列表筛选条件或关联类型/目标，因此原生历史记录重新加载时可以重建相同的通知，而不必复制工单描述或评论正文。

格式错误的工单命令会保持可见但不会被执行。当智能体工单命令开启时，Garcon 还会针对每条受影响的助手消息尽力发送一条 `<garcon-command-rejected>` 回复，其中包含检测到的边缘错误和修正建议。对于 JSON 正文，请先序列化为 JSON，然后只对 `&`、`<` 和 `>` 做一次 XML 转义，保持外层标签不变。只重试被拒绝的候选命令：同一条消息中其他有效的命令可能已经执行过了。

工单结果和拒绝反馈会作为隐藏的服务器控制输入排入后续轮次的队列，并遵循队列暂停状态。它们绝不会引导正在进行的轮次：提供商可能会确认收到一次迟到的引导，却并不把它采样进上下文。它们也都不会创建用户消息。待处理的反馈只存在于进程内存中，服务器重启即丢失；原生历史记录重新加载会重建通知，但不会重放命令或反馈。

其他写操作：

```bash
garcon-cli ticket release G-42 --expected-revision 4
garcon-cli ticket reopen G-42 --expected-revision 5
garcon-cli ticket comment-edit G-42 --comment-id 33333333-3333-4333-8333-333333333333 --expected-revision 1 --body 'Updated progress.'
garcon-cli ticket comment-delete G-42 --comment-id 33333333-3333-4333-8333-333333333333 --expected-revision 2
garcon-cli ticket link G-42 --expected-revision 6 --target-id G-43 --target-revision 1 --link-kind blocks
garcon-cli ticket unlink G-42 --expected-revision 7 --target-id G-43 --target-revision 2 --link-kind blocks
```

`related` 是不带方向的关联类型，作为 `blocks` 的替代。父子分组并不意味着阻塞。已被取消的阻塞工单在解除关联或以“已完成”关闭之前，一直视为未解决。编辑或移除评论仅限评论作者本人。移除会隐藏当前的评论正文，但在活动历史中保留所有历史版本；这不等于从历史中抹去内容。

读取操作有数量上限。列表支持按项目、状态、优先级、单个标签、负责人、可认领状态以及字面的标题/描述查询词筛选。列表和历史的条数限制默认为 50，最大 100。请带着相同的筛选条件跟进返回的分页游标：

```bash
garcon-cli ticket list --before-number 100 --expected-collection-revision 12
garcon-cli ticket read G-42 --include-description false --comment-limit 10 --before-comment-sequence 21 --expected-collection-revision 12
garcon-cli ticket history G-42 --before-sequence 300 --limit 20
```

列表和评论的分页跟进要求使用返回的集合修订版本号；如果它已改变，请从第一页重新获取。不可变的活动历史不需要版本防护。`--include-description false --comment-limit 0` 只读取元数据和关联关系。响应绝不会悄悄截断人工编写的正文内容。

每个写操作都会在提交**之前**，先向 stderr 打印它生成的请求 ID、预期的存储 ID 以及解析出的重试命令前缀。创建操作还会打印解析出的项目。如果确认结果丢失，请使用这个连接前缀配合相同的工单操作和请求正文，并替换或添加打印出的 `--request-id`、`--expected-store-id` 以及推断出的创建 `--project`。该前缀包含配置根目录和选定的运行角色，绝不会使用 `auto`。请替换旧的连接选项，而不是把重复的选项追加在后面。改用本地执行器而不是原来的执行器重试，属于不同的授权来源，不会触发去重。即使之后工单又被编辑过或服务器重启过，服务器也会返回最初已提交的结果。该结果只确认最初那次操作；要查询当前状态请使用 `read`。相同身份下负载内容不同会产生冲突。更换过的工单数据库有不同的存储 ID，会拒绝过期的请求。CLI 绝不会自动重新提交写操作，也不会把标准输入内容保存下来用于恢复。

`--stdin` 以严格 UTF-8 格式提供创建描述、评论正文或关闭说明，最大 48 KiB；它与对应的内联参数互斥。编码后的请求必须放进 64 KiB 以内，因此包含大量转义字符的文本可能需要更短的正文。`--json` 只在标准输出上输出类型化响应；进度和重试提示保留在 stderr 上。供人阅读的输出会把终端控制序列显式呈现出来；JSON 保持无损，同时转义终端控制字符。退出码 0 表示已确认成功，2 表示 CLI 输入无效，3 表示领域或传输错误。被中断的命令以退出码 130 退出，但操作可能已经提交。

## 浏览器 {#browser}

`garcon-cli browser` 用于操控[执行器上的浏览器标签页](./executor/browser.md)中介绍的执行器拥有的浏览器标签页。这是智能体使用浏览器的方式：任何拥有 Shell 工具的提供商都可以在它的轮次内调用这些命令并读取结果。每个命令都可以通过控制器直连 HTTP 或已授权的执行器网关，配合普通工作区 CLI 访问权限来使用。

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

| 命令 | 作用 |
| --- | --- |
| `tabs` | 列出标签页 ID、当前持有者以及可见对话框的 ID。 |
| `open [<url>]` | 打开一个由智能体持有的标签页并打印它的标签页 ID。不带协议的地址：回环地址、IP 地址和显式端口默认使用 `http`，其余使用 `https`。 |
| `close <tab-id>` | 关闭一个标签页；关闭一个已经不在的标签页也会成功。 |
| `navigate <tab-id> <url>`、`back`、`forward`、`reload` | 导航该标签页。 |
| `snapshot <tab-id>` | 以缩进行的形式打印无障碍树，例如 `- button "Sign in" [ref=e12]`。 |
| `click <tab-id> <ref> [--button left\|middle\|right] [--double]` | 点击元素的中心位置。 |
| `hover <tab-id> <ref>` | 将指针移动到元素上方。 |
| `type <tab-id> <ref> <text\|-> [--submit]` | 替换输入框的值；加上 `--submit` 后会在输入后按 Enter。 |
| `press <tab-id> <key>` | 按下一个键，例如 `Enter`、`Tab` 或 `Control+A`。 |
| `select <tab-id> <ref> <value>...` | 按值或可见标签选择选项。单选下拉框只接受一个值。 |
| `scroll <tab-id> [--ref <ref>] [--dx <px>] [--dy <px>]` | 只给元素引用时会把该元素滚动到可视区域内。给偏移量时会在元素处或视口中心滚动，并在滚动稳定后返回。 |
| `upload <tab-id> <ref> <path>...` | 为一个文件输入框设置最多 32 个文件。 |
| `evaluate <tab-id> <expression\|->` | 在页面中执行 JavaScript 并打印 JSON 结果。`undefined` 打印为 `undefined`，配合 `--json` 时 `valueJson` 为 null；函数、Symbol 和 `NaN` 打印为其描述文本的 JSON 字符串。 |
| `wait <tab-id> [--text <text>] [--url <fragment>] [--timeout-ms <ms>]` | 等待页面文本或 URL 片段出现，在 1 到 30,000 ms（默认 10,000）范围内每 250 ms 轮询一次。 |
| `screenshot <tab-id> --output <file.png> [--force]` | 把视口写入 PNG 图片，无论文件扩展名是什么。 |
| `dialog <tab-id> accept\|dismiss --dialog-id <id> [--text <prompt-text>]` | 回答标签页中打开的 JavaScript 对话框。不带 `--text` 的 `accept` 会提交输入提示框的默认文本；`--text` 只适用于 `prompt()` 对话框。 |
| `release <tab-id>` | 解除智能体的持有状态，让人或另一个智能体可以使用该标签页。 |

每个命令都接受 `--executor local|<uuid>`。省略它时，命令使用 CLI 上下文的默认执行器：通过控制器时默认本地执行器，通过网关时默认来源执行器，绝不会在失败时回退到本地执行器。标签页及其 ID 属于那台执行器；操作另一台执行器上的标签页需要在每条命令中都显式带上相同的 `--executor`。

即使由人在终端里运行，CLI 也始终以智能体身份执行操作。控制器会附加在 Garcon 设置中配置的站点策略，执行器会在导航前和每个操作前，针对页面当前源强制执行该策略。智能体只能打开 `http`、`https` 和 `about:blank` URL，策略按站点决定访问、下载和上传权限；默认允许访问和下载，拒绝上传。无法通过 CLI 查看或修改这套策略。

一个标签页可以由人持有、由智能体持有或无人持有。智能体打开的标签页一开始由智能体持有。在人持有标签页期间，智能体的操作会失败并返回 `BROWSER_USER_IN_CONTROL`；请另开一个标签页，或请对方点击让智能体继续。`release` 会把标签页交还回去。无人观看的智能体持有标签页，在 30 分钟没有智能体请求后会关闭。

元素引用（ref）来自该标签页最新的快照。更新的快照或主框架导航都会使旧引用失效，使用已失效的引用会报错 `BROWSER_STALE_REF`：请重新获取快照并使用其中的引用。快照上限为 20,000 个字符，脚本执行结果上限为 64 KiB；发生截断时会在 stderr 上报告。在 JavaScript 对话框打开期间，页面操作都会失败，直到用 `dialog` 回答它为止。没有任何命令会等待对话框出现；请轮询 `tabs --json` 并读取标签页的 `dialogId`。把那个确切的值传给 `dialog --dialog-id`；之前一个对话框的 ID 不能用来回答替换它的新对话框。ID 为 null 表示智能体看不到有对话框打开。当人持有标签页，或执行器无法同时确认对当前文档和对话框源（origin）的访问权限时，控制器会对智能体隐藏这个 ID。一个被允许的 `about:blank` 页面仍然可以有可见的 ID。

一个执行器最多持有八个浏览器标签页，弹窗也计入这个上限。页面打开的弹窗如果超出上限会立即被关闭，尽管页面的 `window.open` 仍然返回一个窗口对象；如果少了弹窗，请先关闭一个标签页再重新执行该操作。

控制器把所有 CLI 标签页记录（包括 `release`）限制为只包含 `tabId`、`holder` 和 `dialogId`。无论站点访问权限如何，都会省略 URL、标题、对话框内容和下载信息。纯文本输出显示这些 ID 和持有者；`snapshot` 和 `evaluate` 会额外附上各自的结果。`--json` 打印控制器返回的类型化响应。截图的 JSON 报告写入的路径、尺寸和字节数，而不是图片本身。负的滚动偏移量请写成 `--dy=-600`。

`type -` 和 `evaluate -` 从 CLI 运行位置的标准输入读取最多 64 KiB 的 UTF-8 文本；输入的文本末尾会去掉一个换行符。上传路径指的是标签页所在执行器上的文件。当标签页就在 CLI 所在的执行器上时，相对路径基于当前目录解析；对于另一台执行器，路径必须是绝对路径，并原样发送。`screenshot --output` 在 CLI 运行位置以原子方式写入一个私有 PNG 文件，除非提供 `--force`，否则拒绝覆盖已存在的路径，并且无论如何都拒绝写入目录。写入失败时会报告操作系统给出的原因，例如父目录不存在。

操作只提交一次，绝不会自动重试。提交后出现的超时、回复丢失、中断或服务器错误，都可能意味着操作已经执行了；CLI 会如实说明，并保持标签页现状不变。`BROWSER_ACTION_PARTIAL`（HTTP 422）同样意味着页面可能已经改变，例如输入成功但提交失败。重试之前请先用 `snapshot` 检查标签页。明确的拒绝（例如引用过期或有人正在控制）会保留其原始错误。退出码遵循[异步投递与引导](#asynchronous-delivery-and-steering)中的表格：`2` 表示输入无效，`3` 表示浏览器错误、传输错误或结果未知，`130` 表示被中断。

## 启动与恢复 {#start-and-resume}

供人阅读的元数据、对话记录显示和诊断信息会把终端控制字符显式渲染出来。JSON 和导出的文档保持无损。当标准输出是终端时，助手的最终回复会转义控制字符；通过管道输出最终回复时则保留原始文本。

启动一个可见聊天并等待它已受理的轮次：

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

纯文本格式下，`start` 和 `resume` 会在等待之前先打印已受理的句柄信息。

```text
chat id: 1785337200123456
turn id: 7fc16cb7-53e0-4c10-a4a4-cd85900eb548
```

恢复同一个智能体会话，不重复指定它已保存的选项：

```bash
garcon-cli --runtime controller resume 1785337200123456 \
  "Address the review findings."
```

启动一个聊天而不等待它的轮次结束：

```bash
garcon-cli --runtime controller start-async \
  --cwd /path/to/project \
  --agent codex \
  --model gpt-5.4 \
  "Investigate the failing release check."
```

`start-async` 打印已受理的聊天 ID 和轮次 ID 后立即返回。`--json` 输出一个带版本号的信封对象，包含确切的回执、委派父聊天、派生关系、服务器实例、工作区以及标题更新结果。当必须精确确认完成的是哪一轮时，请把轮次 ID 交给 `wait` 使用。

同步的 `start --json` 和 `resume --json` 会把一个带版本号的文档缓冲到轮次结束再输出。它们复用对应的异步受理字段，并额外加上 `turnReceipt`；`resume` 还会报告它的标题更新结果。失败、被中断以及输出不可用的回执仍然会打印出来，随后 CLI 返回与纯文本输出相同的非零退出码。

如果在同一台控制器上受理后轮询失败，同步的 `start`、`resume` 和带提示词的 `fork` 会在 stderr 上报告已受理的 `chatId` 和 `turnId`。标准输出的 JSON 保持为空。被中断和控制器重启有各自独立的诊断信息。执行可能仍在继续。在重新提交之前，请在 Garcon 中查看那个确切的轮次，或在有回执读取权限时使用 `wait <chat-id> --turn <turn-id> --json`。

如果希望立即拿到句柄，请使用 `start-async --json` 或 `resume-async --json`，然后接 `wait --json`。请先查看[恢复权限规则](#asynchronous-delivery-and-steering)。改用异步恢复可能会启用继承来的跳过权限检查模式。

通过 CLI 创建的新聊天会带上 `cli` 标签。用 `--tag review --tag delegated` 可以添加多个可重复的标签。`--title` 设置聊天标题。

新的聊天标题写入在去除首尾空白后最多 4 KiB 的 UTF-8 字节数，重命名和 `--title` 都受此限制。已存储的超长标题会保留到执行一次明确且不超限的重命名；在修复之前，它们仍可能导致网关读取超限。由分叉产生的标题会为数字后缀预留空间。自动生成的标题仍保持更严格的 120 字符上限。

当新聊天是从现有聊天委派出来时，使用 `--parent <chat-id>`，例如一个智能体启动另一个智能体来做审查。Garcon 在 `parentChatId` 中记录委派父聊天，并在侧边栏把子聊天嵌套在它下面。父聊天必须存在于同一个工作区中。声明父聊天不会复制对话记录内容、不会继承执行设置，也不会让两个聊天中的任何一个等待另一个。`--parent` 只在创建时有效，不能与 `resume` 一起使用。事后修改委派关系请使用 `set-parent`。

当控制器报告某个条目存在文本或脚本错误时，`garcon-cli list prompts` 和 `garcon-cli list scripts` 会把它标为 `unavailable`。即使加上 `--json`，列表也不包含文本和 Python 源码。在新建聊天中选择它之前，请先修复该文件或保存一个替代版本。

对于 `start` 和 `start-async`，同时省略 `--preamble` 和 `--no-preamble` 时，服务器会根据新聊天的项目、智能体和标签自动选择条目。委派的聊天不会继承父聊天的标签或选择。

使用 `--no-preamble` 表示明确不做任何选择。另一种方式是可以重复传入 `--preamble <alias|uuid>` 来选择文本提示词或默认脚本分组，或传入 `--preamble <alias|uuid>:<group>` 来选择命名的脚本分组。例如，`--preamble 11111111-1111-4111-8111-111111111111:member` 选择的是已安装文件中名为 `member` 的分组。顺序很重要。每个条目只能选择一次，可使用别名或小写 UUID v4。分组名称必须匹配 `[a-z][a-z0-9_]{0,63}`。选择默认分组时请省略后缀，因为 `:default` 是非法的。`resume` 保留聊天现有的选择。

`garcon-cli show <alias|uuid>` 显示保存的提示词或脚本。展开提示词时，用 `--expand` 使用默认参数，或用 `--arguments <text>` 指定参数。可用 `--chat <id>` 或 `--cwd <path>` 提供上下文。脚本不支持这些选项。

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

CLI 支持可写操作的委派，不会强制进入计划模式。权限和推理强度取值使用所选智能体的实时目录。单独一个 `-` 作为提示词时会从标准输入读取 UTF-8 文本。如果提示词文本以类似选项的参数开头，请在前面加 `--`。在以 `start`、`start-async` 或 `resume` 开头的命令后面，以命令单词开头的提示词没有歧义。

对于长任务，请在 Codex 的推理强度菜单中选择**持续**，或使用 `--agent codex --model gpt-6.3-astra --reasoning-effort persistent`。这会给 Codex 更长的单轮思考时间，并可能消耗更多 token。它不会安排新的轮次，也不会重启被中断的工作。在把现有聊天切换到另一个模型之前，请选择**默认**（`--reasoning-effort none`）或其他推理强度。

对于 `start`、`start-async` 以及交接给其他智能体的 `resume`，省略 `--reasoning-effort` 时，如果已保存的推理强度与所选模型兼容，就保留该设置。在非 GPT-6.3-Astra 的模型上，已保存的“持续”（Persistent）强度会回退为 `none`。显式请求的不兼容推理强度会被拒绝，不会被悄悄替换。

在终端中按 Ctrl-C 中断只会把 CLI 脱离连接，不会停止 Garcon 中的工作。

## 分叉聊天 {#fork-chats}

在来源聊天当前的对话记录水位线处创建整个聊天的分叉：

```bash
garcon-cli --runtime controller fork 1785337200123456
```

加上提示词可以原子地创建分叉并启动它的第一个轮次。这是一次服务器操作，而不是先分叉再单独受理一次恢复：

```bash
garcon-cli --runtime controller fork 1785337200123456 \
  "Continue the investigation in a separate chat."

garcon-cli --runtime controller fork-async 1785337200123456 \
  --json "Run the independent review."
```

不带提示词的 `fork` 在创建完成后立即返回。带提示词的 `fork` 会等待新轮次完成，而 `fork-async` 会立即返回已受理的分叉和轮次身份标识。单独一个 `-` 消息会从标准输入读取。所有形式都接受 `--json`；同步带提示词的 JSON 输出会在 `fork-async` 输出的相同受理字段基础上额外加上 `turnReceipt`。

当提供商无法产出一个已收敛的原生分叉时，分叉会直接失败，不会自动改用其他方式。只有在冻结的 Garcon 台账分叉是可接受的回退方案时，才传入 `--allow-handoff-fork`。这种回退方案保留与提供商无关的对话记录，但会启动一个新的原生会话。按消息位置分叉不由这个 CLI 命令提供。

带提示词的 `fork` 和 `fork-async` 在控制器和执行器两种运行角色下都会继承来源聊天已保存的执行设置，包括它的权限模式。`--allow-handoff-fork` 只授权使用历史记录回退方案。

带提示词的分叉使用命令台账，在含糊不清的传输失败后能够安全地重试完全相同且已关联的请求。不带提示词的分叉不携带请求身份发送，因此不会自动重试；发生结果不明确的失败时，错误信息会给出已生成的目标聊天 ID，请先检查该聊天。

## 查询精确的选择项 {#discover-exact-selections}

对于 [Shell 命令聊天](./shell.md)，`list models --agent shell` 列出 Shell 执行变体，而 `--model sh|bash|zsh|fish` 选择其中一种。不需要提供商、端点、权限或推理强度选择。启动和恢复保留字面源码，并返回未被解释执行的标准输出文本，包括空内容表示静默成功的情况。

智能体目录条目和 `list agents --json` 总是包含 `executionPolicy`（`conversation` 或 `literal`）和 `selectionLabel`。`list models --json` 也包含这个标签；纯文本列表则把它用作“选择项”列的标题。不完整的执行元数据会被拒绝，而不会被假定为对话模式。

向正在运行的服务器查询提供商、模型、权限或推理强度的准确取值，而不要靠猜测：

```bash
garcon-cli list agents
garcon-cli list providers --agent codex
garcon-cli list endpoints --provider local-openai --agent codex
garcon-cli list models --agent codex --provider local-openai
garcon-cli list permissions --agent codex
garcon-cli list reasoning-efforts --agent codex
```

`list` 系列命令输出紧凑的表格，并支持用 `--json` 供脚本和智能体使用。

`--provider` 接受已配置的提供商 ID 或其完全区分大小写的显示名称。包含空格的名称要加引号。ID 的优先级高于名称。如果多个提供商同名，请使用 ID；按智能体、模型或端点筛选不能消除提供商名称的歧义。这适用于目录查询、启动以及恢复时覆盖模型。解析后的路由和保存的聊天配置始终使用规范 ID。重命名提供商只会改变今后命令可以选择的名称，不会改变现有聊天。

## 按原生会话查找 {#lookup-by-native-session}

通过经过身份验证的服务器解析智能体当前的原生会话绑定：

```bash
garcon-cli lookup-native-session session-123
garcon-cli lookup-native-session session-123 --agent codex
```

查找会在所选执行器上搜索当前的绑定关系。可选的 `--agent` 筛选条件使用精确的智能体 ID。如果控制器知道该执行器已安装的智能体列表，那么不在这个列表里的智能体 ID 会作为不受支持的 ID 被拒绝。如果没有已安装列表，该筛选条件仍然作用于已存储的绑定。执行器不需要在线。恰好匹配一个时，只打印 16 位的 Garcon 聊天 ID 和一个换行符。没有匹配或多个匹配都会报错退出，且不会向标准输出写入任何内容。历史的、已被替换的、已交接的、已清除的以及已删除的绑定不会被搜索。

## 消息展示样式 {#message-presentation}

`start`、`resume` 和 `resume-async` 的消息可以通过 `--message-title` 和 `--message-style info|notice|error|custom` 添加视觉标题。只给标题时样式使用 `notice`。自定义样式使用 `--color <light[,dark]>`。

这些样式只是把消息在 Garcon 中与普通用户消息区分开，不会包含在发送给智能体的提示词中。`--collapsible` 让消息正文初始处于折叠状态。

```bash
garcon-cli --runtime controller resume 1785337200123456 \
  --message-title "Deployment constraint" \
  --color 0ea5e9,7dd3fc \
  --collapsible \
  "Do not deploy until the migration checksum matches."
```

重启、重放、分享和冻结分叉都会保留 CLI 设置的展示样式。显式从原生历史记录重新加载以及提供商原生分叉片段可能会丢失这些样式。

## 搜索与聊天历史 {#search-and-chat-history}

列出有分页上限的一批聊天元数据，可以选用侧边栏的聊天筛选运算符。控制器负责筛选目录和分页。完成端点发现之后，每条 `chats`、`search` 或 `read` 命令只会在任意一个 CLI 监听器上发出一次类型化请求。客户端不会预取聊天目录或翻页拉取整份对话记录。

聊天和搜索摘要包含显式的 `executorId`（旧的本地执行器绑定对应 `local`）。供人阅读的列表、搜索命中和状态信息会把执行器与项目路径分开显示，因为相同的路径可能指向不同的主机。

```bash
garcon-cli --runtime controller chats --json
garcon-cli --runtime controller chats \
  --filter 'project:/garcon tag:cli is:!archived' \
  --limit 50 --offset 0
```

支持的元数据运算符有：`title:`、`tag:`、`agent:`、`model:`、`project:`、精确匹配的 `id:`、直接委派关系 `parent:`、直接派生关系 `source:`、`created-before:`、`created-after:`、`updated-before:`、`updated-after:`、`status:active|unread` 以及 `is:pinned|normal|archived`。可以用 `is:!pinned`、`is:!normal` 或 `is:!archived` 对排序分组取反。用竖线分隔的身份取值在同一个子句内表示“或”的关系，而重复出现的身份子句之间是“与”的关系。重复的标题组和标签组之间也是“与”的关系；智能体、模型和项目取值则会累积为并列的可选值。裸词之间是“与”的关系，匹配聊天标题、项目路径和标签；首条和末条消息预览只有在调用方同时拥有对话记录访问权限时才参与匹配。没有该权限时，元数据投影也会省略根据首条消息派生出的标题。`chats` 按有效活动时间降序排序，并以聊天 ID 作为稳定的并列决胜依据。侧边栏的 `workflow:` 运算符用于在浏览器中筛选工作流运行，而 `chats --filter` 会把它当作裸词处理。

`parent:<chat-id>` 列出直接委派的子聊天；`source:<chat-id>` 列出从该来源分叉或交接产生的后续聊天。两者都不会沿关系继续追溯祖辈节点。一个聊天可能同时匹配这两个条件，但对应不同的 ID。JSON 摘要分别暴露 `parentChatId` 和不可变的 `lineage`，而不是 `parentRelation`。

只有日期的筛选值表示 `00:00:00.000Z`。日期时间必须符合 RFC3339，带有显式的 `Z` 或数字时区偏移，精度最多到毫秒。before 表示严格早于，after 表示严格晚于，均不包含边界时刻。`created-*` 使用聊天创建时间；`updated-*` 使用最后一次对话记录或列表活动的时间。重命名、打标签、置顶和归档更改都不会推进那个活动时间字段。

搜索规范化后的对话记录内容，并把每条命中关联到聊天元数据：

```bash
garcon-cli --runtime controller transcript-search enable
garcon-cli --runtime controller transcript-search rebuild --json
garcon-cli --runtime controller transcript-search status --json
garcon-cli --runtime controller search '"version bump"' \
  --filter 'project:/garcon agent:codex' \
  --sort relevance --limit 20 --offset 0 --snippets 20 --role user --json
```

`--snippets` 接受每个聊天 1 到 20 条结果（默认 3 条）。`--role` 在抽取匹配消息之前，先选定 `user`、`assistant`、`tool` 或 `system` 角色。新建的搜索数据库从创建起就带有覆盖作者字段的索引。没有该索引的现有数据库可以正常打开，在派生索引重建完成之前，按作者筛选会使用逐条匹配的兜底方案；不会在后台自动构建索引，也就不会拖慢新写入。兜底方案在每个搜索词扫描到 12,000 个候选后报告 resultsTruncated。要求旧版 schema 的早期版本在降级时会自动丢弃派生搜索数据库，并对对话记录重新建立索引。

对话记录搜索默认关闭，使用 `transcript-search enable|disable` 显式开启或关闭。搜索开启期间，`transcript-search rebuild` 会删除并重建派生索引，然后开始一次完整重新同步。`transcript-search status` 报告索引阶段、聊天覆盖情况、已排队和正在进行的索引工作、积压量和重新同步进度、最近一次错误代码，以及查询准入、执行和总延迟的统计信息。JSON 格式的状态输出就是经过校验的服务器状态文档。

普通单词的搜索是词法匹配。用引号括起来的词组要求同一个索引条目中出现相邻的词。包含标点符号的词（例如 `#731`、`ABC-123`、`file_name` 或 `/workspace/src/index.ts`）则按字面拼写进行不区分大小写的匹配，保留标点符号，不做词前缀扩展。标识符的词边界是精确的：`#731` 不匹配 `731`，也不匹配 `#7310`。给标识符加引号会保留同样的字面匹配行为；带标点的引号词组也会保留其中的标点。空白字符会被规范化为空格。正文中的标点同样有意义：`TypeError:` 要求带冒号，直撇号和弯撇号（单引号）也被视为不同字符。字面拼写匹配不会折叠重音符号，也不会归一化组合/分解形式的 Unicode 字符。不区分大小写的匹配保留索引现有的 Unicode 分词器和大小写折叠规则的限制；一些较新的 Unicode 大小写配对在索引中并不等价。它的分词器还会把某些较新的符号和私用区字形当作单词字符。后面紧跟这类字符的标识符可能无法单独被搜到，即使那个字符看起来像是标点或 emoji。字面查询保留精确的 FTS 候选，而不是宽泛的前缀候选。没有通配符语法：`*` 只是字面标点符号。前缀匹配会显示为 `prefix("word")`，而不是查询语法。包含撇号的词组请使用双引号；单引号用来界定词组边界，不能在内部包住一个撇号。引号外的空白字符（包括 Unicode 空白字符）用于分隔搜索词。紧跟在 `:` 后面的开引号仍属于同一个词的一部分，例如 `key:"value"`。其他双引号会开始一个独立的词组，闭引号结束该词组：因此 `class="banner"` 和 `"type":"tool_use"` 会被解析为独立的多个词。把整个片段用单引号包起来，例如 `'class="banner"'` 或 `'"type":"tool_use"'`，可要求在同一个条目中出现其字面拼写。各个搜索词在聊天范围内是“与”的关系，可以出现在不同的消息里；长度至少为三个码点的普通无引号单词使用前缀匹配。纯文本结果会显示解释后的查询，把聊天活动时间与片段（snippet）时间戳分开标注，并打印一条精确的后续 `read` 命令，其中带有解析出的工作区、配置目录、可选的服务器断言，以及保留命中锚点所需的任何类别包含参数。片段上的时间戳说明的是匹配消息写下的时间；按活动排序并不是按提到的时间给片段排序。

元数据筛选在排序之前进行，用来缩小服务器候选集。空筛选条件会搜索所有被允许的候选。选中超过 10,000 个聊天的筛选条件会被拒绝，而不会被拆分成多次独立排序的搜索。

搜索结果是分页的。只依据 `page.hasMore` 和 `page.nextOffset` 翻页；结果数组较短并不能证明分页已经结束。在聊天不断变化时，按偏移量分页并不是一致性快照，因此调用方应当对聊天 ID 去重，并在不同页之间核对总数。对于长时间遍历，`--sort created` 是最不容易发生波动的排序方式。

覆盖范围诊断信息写入 stderr。处于待索引、失败、未索引或不支持状态的聊天，意味着搜索结果不能证明某条内容不存在。失败覆盖详情最多包含 20 条带类型的聊天明细，列出受影响的聊天 ID、失败阶段、错误代码、可用的已索引进度位置以及恢复分类；超过 20 条时会另列省略的条数，以便核对总数。同样地，`resultsTruncated` 有两个不同的成因：某个搜索词因行数上限或共享的 3.5 秒扫描预算而停止，或者收集片段时到达了 4.5 秒的截止时间。没搜到某条命中什么也证明不了，`page.total` 只是一个下界。即使每个搜索词都正常结束，片段也可能缺失。每个返回的聊天仍然匹配所有搜索词。在下结论说“没有”之前，请换用更罕见的词或只搜索单个聊天。字面校验使用同一个有上限的 FTS 候选样本，因此仅有标点不同的差异也不能绕过样本数量上限。工具输入和工具结果按大小上限建立索引，所以搜不到某个路径也不能证明这个路径从未被使用过。如果对话记录视图在选定索引页之后发生了变化，响应会报告移除了多少条过期命中。只要这个数量大于零（包括只保留了部分结果的页），CLI 都会发出警告，调用方应当重新运行搜索。`page.hasMore` 和 `page.nextOffset` 始终是权威的分页依据。搜索关闭时会退出并给出确切的开启命令说明。繁忙、超时和索引不可用状态属于可重试的运行时故障。无效的搜索查询会作为参数错误退出。

在固定对话记录视图的同时，围绕某个搜索序号读取有上限的上下文：

```bash
garcon-cli --runtime controller read 1785337200123456 84 \
  -B 5 -A 5 --transcript-view-id view-1

garcon-cli --runtime controller read 1785337200123456 84 \
  --before-context 3 --after-context 8 --include tools --json
```

`-B` 和 `-A` 计算的是筛选之后显示出的条目数。默认情况下，`read` 保留对话主干：用户和助手的消息、助手进度更新、压缩摘要以及沿用记录隔离通知。助手进度更新（`assistant-progress`）是助手在轮次中写给用户的一段精简说明。提供商返回的是缩短后的形式，因此在引用它时，既不能当作逐字原文，也不能当作命令。可选的 `--include` 类别可以重复传入或用逗号分隔：

- `tool-calls`
- `tool-results`
- `reasoning`
- `permissions`
- `diagnostics`
- `handoffs`
- `tools`，同时包含上述两个工具类别的简写

工具条目默认不包含（opt-in），因为它们可能占满整个有上限的上下文窗口，但它们往往是判断命令、文件路径和失败原因的关键证据。如果锚点本身被排除在外，`read` 会失败并指出所需的类别。提供对话记录视图 ID 可以防止已更改或已分叉的对话记录返回不匹配的上下文；当视图过期时请重新搜索。

Garcon Script 请求属于 `tool-calls` 条目，脚本执行结果以及子聊天或监视更新属于 `tool-results` 条目。被排除的锚点会指出所需的类别，例如 `--include tool-calls` 或 `--include tool-results`。`tools` 同时包含两者。CLI 读取会隐去脚本源码，并省略发起请求的执行器 ID。该命令是只读的，绝不会执行存储的脚本代码。

纯文本的 `read` 输出会隐去 data URL，并把每个渲染后的条目截断到 4,000 个字符。`read --json` 保留有上限窗口内完整的规范化值；当包含工具类别时，可能会暴露敏感的工具输入或结果。锚点是必需的；当周边上下文达到服务器的字节或扫描上限时，stderr 会报告截断。如需完整归档的对话记录，请使用 `export`。

## 等待与状态 {#wait-and-status}

重新连接到已经受理的轮次，而不重新提交它的提示词：

```bash
garcon-cli --runtime controller wait 1785337200123456 \
  --turn 7fc16cb7-53e0-4c10-a4a4-cd85900eb548
```

`wait --json` 打印一条最终的轮次回执。有可用输出时，其中包含一个 `text` 值：由具体集成选出的完整助手最终回复，包含它的全部文本部分，不含此前的过程性评论。同步的 `start`、`resume`、带提示词的 `fork` 以及纯文本 `wait` 使用的都是同一个结果。明确为空的最终回复算成功，但没有回答文本；一个成功但找不到可识别最终回复的轮次会报告 `no-final-response` 并以非零状态码退出。失败和被中断的轮次绝不会把部分过程性评论当作最终回答返回。回执属于当前运行的服务器进程，即使持久化的对话记录仍然可用，回执也可能在重启或保留缓存淘汰后过期。

当没有已保留的轮次句柄可用时，请查看当前的聊天级进度：

```bash
garcon-cli --runtime controller status 1785337200123456
garcon-cli --runtime controller status 1785337200123456 \
  --messages 20 --json
```

`status` 默认报告处理状态、执行控件、待处理的输入、待处理的权限请求，以及最近 10 条规范化的对话记录消息。纯文本的权限行包含确切的权限请求实例 ID、运行 ID 和服务器实例防护信息；对于支持布尔决定的请求，还会附上可直接在 shell 中安全执行的允许和拒绝命令。结构化权限行则根据问题的类型提供类型化的答案模板（用于选项选择或自由文本），而不是提供允许命令。即使加上 `--messages 0` 或对话记录不可用，它们仍然可见。`--messages` 接受 0 到 200；0 表示跳过加载对话记录。JSON 是稳定的机器可读接口；纯文本会隐去图片正文并截断长消息。

当提供商提供了理由说明时，`status` 会包含 `permission reason:` 字段；浏览器权限卡片和对话记录也会保留它。对于 Claude Code，Garcon 在 `bypassPermissions` 和 `manualBypass` 两种模式下都会自动批准单个工具请求。`AskUserQuestion` 在两种模式下仍然需要交互回答。

`status` 是一次性的非事务性观察。当必须精确确认完成身份时，请把 `wait` 与确切已受理的聊天 ID 和轮次 ID 一起使用。

使用 `status` 显示的全部防护信息，提交对某条特定待处理权限请求的决定：

```bash
garcon-cli --runtime controller permission-decision 1785337200123456 \
  permission-occurrence-id allow \
  --run run-id --server-instance server-instance-id --json
```

用 `status` 显示的确切 ID 回答结构化问题：

```bash
garcon-cli --runtime controller permission-answer 1785337200123456 \
  permission-occurrence-id \
  --answers '[{"questionId":"question-id","selectedOptionIds":["option-id"]}]' \
  --run run-id --server-instance server-instance-id --json
```

`--answers` 是一个 JSON 数组，每回答一个问题对应一行。每行有一个唯一的 `questionId` 和一个 `selectedOptionIds` 数组（其中的选项 ID 互不重复）。要跳过或拒绝该请求，请使用 `permission-decision ... deny`。对于不带选项且不能输入自由文本的问题，使用 `selectedOptionIds: []`。普通的 `permission-decision ... allow` 不是对问题的回答：它会返回校验错误（退出码 2），并让问题继续保持待处理状态，等待 `permission-answer`。

带 `allowFreeText: true` 的问题还接受如下形式的自由文本回答：`{"questionId":"QUESTION_ID","selectedOptionIds":[],"text":"Custom answer"}`。除非问题同时带有 `allowNotes: true`，否则文本会取代选项选择。另外，独立地，带 `allowNotes: true` 的问题接受在已选选项之外附加一条备注，例如 `{"questionId":"QUESTION_ID","selectedOptionIds":["OPTION_ID"],"text":"Only for tests"}`。文本和备注均不能为空或只含空白字符，每条回答最多 16 KiB UTF-8。选项回答不带备注时请省略 `text`。每个待处理的问题都必须有一条对应的回答。同一份负载在控制器和执行器 CLI 网关上都可用，但受网关总请求大小限制。敏感输入仅在界面上隐藏：提交的回答仍然是对话历史的一部分。

该命令绝不会去获取或替换为最新的一条请求。它的确定性幂等身份绑定了服务器实例、聊天、运行和权限请求实例 ID，同时完整负载还绑定了决定内容。重复相同的决定会重放它已保留的结果；尝试相反的决定会产生冲突，而不是去回答一条更新的请求。重启之后，旧的审批控件一律拒绝操作。重放和冲突保护在有上限的命令记录仍被保留时有效。在提供商发生结果不明的失败且记录随后被淘汰之后，不再保证有防重试保护；请在做下一次决定之前检查实时的权限状态。只要记录仍被保留，提供商确认送达失败就会报告为结果未知，且不会自动重新投递。执行器从未收到的决定（例如在重连期间发出的决定）会报告为未送达，并让请求保持待处理状态；等执行器就绪后重复执行同一条命令即可将它送达。

## 聊天元数据 {#chat-metadata}

聊天列表和聊天快照 API 的摘要包含可为空的 `activityStatus`：`working`、`complete`、`error` 或 `pending-user-action`。控制器和执行器 CLI 网关返回相同的状态；这不会改变 CLI 语法。

聊天快照可能包含每个排队轮次的所属智能体和所属执行器。这些未来轮次的归属者不会改变 CLI 命令使用的当前持久所有者。

把生命周期和元数据设置为明确的期望值：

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

这些命令是目标状态设置器，不是对开关切换路由的包装。重复执行同一条命令只会收敛到同一状态，不会重新排序或产生另一次更改事件。置顶和归档是互斥的分组。`set-tags` 替换的是完整的规范化标签集合，包括 `cli` 标签；`--clear` 明确表示空集合。每个命令都支持 `--json`，并报告权威状态是否发生了变化。并发写入元数据时采用后写者获胜（last-writer-wins）语义。丢失或格式异常的写操作确认以及含义不清的服务器错误会报告为结果未知，而不是证明请求从未到达。重试之前请先检查当前值；元数据和搜索维护类的写操作不会被自动重试。结构化参数校验失败和发送前拒绝仍是明确确定的。CLI 会先用 `GET chats/tags` 核对任何更早一次结果不确定的标签保存，然后使用原子目标集合接口 `PUT chats/tags`。浏览器的 `PATCH chats/tags` 保留其比较并设置（compare-and-set）基线。针对这一转发的 API 变更（执行器协议修订版本 12），请一起升级控制器和工作进程。

`set-parent` 按精确的聊天 ID 设置、替换或清除委派父聊天。分叉和交接产生的后续聊天也可以被指定父聊天，而不会改变它们的派生关系。两个聊天都可以处于运行中、已归档状态，或位于不同的执行器上；目标执行器是否就绪没有影响。自己作为父聊天以及委派循环会被拒绝；派生关系不参与这项检查。此后，新父聊天的智能体可以通过委派命令请求恢复、停止或删除此聊天，原父聊天的智能体则失去这一权限。已经受理的工作及其结果接收方保持不变。设置父聊天不会执行工作、不会复制上下文，也不会订阅完成通知。打开的 Web 应用会自动刷新嵌套结构和父聊天筛选器。聊天地图只显示不可变的分叉/交接派生关系，所以指定父聊天不会改变它的拓扑结构。

普通的分叉和 `/handoff` 交接在启动时都没有委派父聊天。智能体命令中 `fork="true"` 的启动会同时显式记录委派父聊天和被复制源聊天的水位线。仅凭派生关系不会获得委派控制权。

浏览器和 CLI 对父聊天的修改都采用后写者获胜语义。一次结果不确定的保存可能已经改变了实时关系和委派权限。请先检查成员关系列表再显式重试；下一次 `PUT chats/parent` 会先核对任何未确认的保存，再应用其目标值。没有自动重试或单独的恢复端点。删除父聊天仍然不会级联删除子聊天。执行器协议修订版本 45 在转发的聊天负载中把委派关系和派生关系分开；请一起升级控制器、工作进程、浏览器和 CLI。CLI 自动化信封使用 schema 2。工作区迁移版本 10 会把注册表 schema 5 转换为 6，而不重写对话记录。旧版的委派记录保留其父聊天，但无法恢复未记录的快照派生关系。此次升级与旧的二进制文件不兼容。

## 导出 {#export}

在固定的台账水位线上导出完整对话记录为 Markdown 或 XML：

```bash
garcon-cli --runtime controller export 1785337200123456
garcon-cli --runtime controller export 1785337200123456 \
  --format xml --exclude tools --exclude reasoning \
  --output transcript.xml
```

不带 `--output` 时，标准输出只包含文档内容。文件输出是私有且原子的；除非提供 `--force`，否则拒绝写入已存在的路径。

Markdown 适合供人和智能体阅读。XML 使用显式的类型化元素，是权威的机器可读结构格式。两种格式都保留持久序号，因此被筛选掉的空缺仍然清晰可见。

`--exclude` 可以重复传入或用逗号分隔。可选类别有：

- `tool-calls`
- `tool-results`
- `reasoning`
- `permissions`
- `diagnostics`
- `handoffs`
- `tools`，同时包含上述两个工具类别的简写

用户和助手的消息、压缩摘要以及沿用记录隔离说明不能被排除。排除规则只作用于顶层条目；排除工具调用并不会移除嵌套在被保留的权限条目中的工具调用信息。

助手进度更新属于对话主干的一部分。Markdown 会把它们列在 `Assistant progress` 标题下，XML 则使用 `<assistant-progress>` 元素，使它们与助手的逐字回复文本区分开。提供商返回的是精简后的文本；不要把它们当作助手的原话引用。分享内容的纯文本对话记录中也使用同一个标签 `Assistant Progress`。

Garcon Script 请求属于 `tool-calls` 条目，脚本执行结果以及子聊天或监视更新属于 `tool-results` 条目。导出使用隐去敏感内容的投影。脚本请求保留其工具标识和类别，源码被替换为 `{unavailable: 'redacted'}`；脚本结果则省略发起请求的执行器 ID。格式错误、混合内容或超长请求会显示为被拒绝的占位符，并附带其帧错误代码。

导出通过正在运行的、已验证身份的服务器读取 Garcon 的权威台账。会话原生引用和提供商私有元数据不会进入规范化折叠结果。分享功能是独立的：分享（Share）发布一份持久化的公开快照，而导出读取的是当前的私有台账，不会改变已有分享的内容。

导出、分享和交接产物共享每个控制器最多四个同时在处理的对话记录快照的上限。准入检查在读取快照之前进行，并一直保持到渲染完成。超出的请求会以可重试的 HTTP 503 `TRANSCRIPT_WORK_BUSY` 失败；它们不会排队，也不会被自动重试。每个对话记录工作线程除了正在处理的任务外，最多额外接纳八个等待中的任务。

## 交接产物 {#handoff-artifacts}

为整段对话摘要生成一份有大小上限的 XML 投影：

```bash
garcon-cli --runtime controller handoff 1785337200123456 \
  --context-window-size 131072 --output handoff.xml
```

`handoff` 是只读的：它不创建聊天、不更改智能体或所有者、不启动运行，也不追加任何对话记录行。

上下文窗口是消费该产物的模型的 token 容量。Garcon 使用通用估算把产物大小限制在该容量的 75%，为指令和回复留出余量。不同模型的 token 用量会有差异。

每个保留的来源元素都带有它的持久序号。空缺标记和文件回执会披露被省略或缩略的条目、对话记录视图和水位线、估算用量、字节数和 SHA-256 哈希值。

助手进度更新以 `<assistant-progress>` 元素保留。在预算紧张时，它们的优先级排在助手正文文本正下方，与 read、grep、glob 和 list 调用的优先级相同。

需要全面概括的高层总结时，请使用交接产物。需要精确枚举和逐字引用时，请使用完整的 XML 导出。

## 异步投递与引导 {#asynchronous-delivery-and-steering}

`resume-async` 提交到一个现有聊天，并在 Garcon 一受理它就立即返回。该轮次在 SPA 中保持可见且可停止，并继承目标聊天已保存的执行设置。

```bash
garcon-cli --runtime controller resume-async 1785337200123456 \
  "Implement the reviewed changes and run the focused tests."
```

如果目标聊天正忙，命令会以退出码 `3` 退出，既不进入队列也不引导。传入 `--allow-steer` 则会改为把内容投递进当前活跃的轮次。`--allow-steer` 绝不排队：

```bash
garcon-cli --runtime controller resume-async 1785337200123456 \
  --allow-steer \
  --message-title "New blocker" \
  --message-style error \
  "Also update the migration test."
```

成功输出会指明 `delivery: new-turn|steer` 以及已受理的轮次 ID。`--json` 输出一个带版本号的信封对象，包含确切的回执、投递方式、委派父聊天、派生关系、服务器实例和工作区。对于引导投递，`steerAcknowledgement` 在 Garcon 已写入引导内容但没有提供商回执时报告 `submitted`，在提供商已确认收到时报告 `confirmed`。纯文本输出会标出未经确认的回执状态。这两种确认状态都不能保证模型遵循了引导内容。Garcon 对运行/引导竞争的重试次数有上限。重新发送未经确认的引导之前，请先检查响应。

通过执行器网关调用时，两个恢复命令都会先读取一份只有一条消息的快照。聊天必须在规则范围内，且调用方需要**聊天元数据**和**读取对话记录**权限。随后两者都会尝试 Run 操作，这需要**启动和恢复聊天**权限，即使聊天正忙也一样。

- `resume-async` 继承已保存的权限模式，包括 `manualBypass` 和 `bypassPermissions`。一个空闲的聊天即使没有**控制运行中的聊天**权限，也没有“答复提供商权限请求”权限，仍然可以启动新轮次。
- `--allow-steer` 只改变聊天忙碌时的投递方式。只有 Run 被明确拒绝并返回 HTTP 409 `SESSION_BUSY` 时，才允许尝试引导（Steer），而引导同样要求“控制运行中的聊天”权限。仅有“控制运行中的聊天”权限不能通过这条命令进行引导。拒绝会直接结束本次投递。如果在引导之前轮次已经结束，CLI 可以重试最初的 Run 操作。
- 同步的同一智能体 `resume` 绝不会进行引导。在一个保存了任一跳过权限检查模式的空闲聊天上，必须用 `--permissions` 显式选择一个受支持的模式，否则 Run 会返回 HTTP 422 `EXPLICIT_BYPASS_REQUIRED`。在忙碌聊天上新发起的转发 Run 会先返回 HTTP 409 `SESSION_BUSY`。显式指定的模式会使用所属执行器的目录以及该聊天当前的所有权代次。
- 读取回执需要“控制运行中的聊天”权限，与是否获准启动无关。同步的 `start` 和带提示词的 `fork` 同样如此。回执读取被拒绝不会取消一个已受理的轮次。

各项请求以及额外授权（例如标签操作需要的“工作区维护”权限）请参阅[转发操作与授权检查](./executor/cli.md#forwarding-allowlist)。

Codex 的异步问题属于对话消息，不是待处理的权限请求。在浏览器中，智能体继续工作的同时，每个内联问题都可以独立回答。回答采用与 `resume-async --allow-steer` 相同的“引导或启动”策略，绝不会进入队列，也不会使用 `permission-answer`。CLI 可以通过 `resume-async --allow-steer` 发送结合上下文的文字回答；没有单独的选择问题选项命令。

提交的回答仍然是普通的对话记录消息。一条已记录的回答或一次成功的引导并不能证明模型已经读到了它。轮次结束后问题仍然可以继续回复，但来自前一个智能体所有权的控件是只读的。未发送的表单草稿和本地关闭问题提示的状态，在同一个标签页内切换聊天时会保留，但在浏览器刷新后不会保留。从原生历史记录重新加载时，如果原生历史记录提供结构化问题，它们会被保留；含义不明的旧版记录则保持为纯文本，而不是猜测还原成交互表单。

CLI 退出码：

| 退出码 | 含义 |
| --- | --- |
| `0` | 命令成功完成 |
| `1` | 已受理的智能体轮次执行失败 |
| `2` | 参数、选择项或请求无效 |
| `3` | 运行时故障、传输错误、忙碌或不可用结果 |
| `4` | 已受理的轮次被停止，或其所属聊天已被删除 |
| `130` | 终端命令被中断 |

## 展示行与停止 {#presentation-rows-and-stop}

`add-row` 追加一条持久的仅用于展示的行，而不向智能体提交任何工作。它不包含在模型上下文中，也不参与对话记录搜索。

```bash
garcon-cli --runtime controller add-row 1785337200123456 \
  --color 7c3aed,c4b5fd \
  --markdown \
  --collapsible \
  --title "Consultation status" \
  "**The architecture review is complete.**"
```

`add-row --json` 输出一个带版本号的信封对象，包含完整关联的服务器响应，其中有持久序号、对话记录视图、展示样式、格式、披露说明、时间戳，以及该行是新追加的还是作为重复项重放的。

`stop` 通过与 SPA 停止按钮相同的命令来中断当前活跃的轮次：

```bash
garcon-cli --runtime controller stop 1785337200123456
```

`stop --json` 输出一个带版本号的信封对象，其中包含聊天范围的停止回执、权威结果和执行控件状态。当停止协议本身不提供受影响的轮次 ID 时，它不会凭空编造一个轮次 ID。

如果存在排队消息，停止操作会暂停队列。在发送新的直接轮次之前，请先在 Garcon 中恢复队列。Ctrl-C 只会让终端脱离连接，不会发送停止指令。

## 连接规则 {#connection-rules}

CLI 连接到在同一个操作系统账号下运行的控制器或执行器：

- `--config-dir <directory>` / `GARCON_CONFIG_DIR` 选择配置根目录（默认是 `~/.garcon`，Windows 上是 `%USERPROFILE%\.garcon`）。
- `--runtime auto|controller|executor` / `GARCON_RUNTIME` 选择角色（默认 `auto`）。

命令行标志优先于环境变量；空的环境变量值视为未设置。工作区标志只配置控制器的存储位置。CLI 从控制器获知当前活动的工作区。它不使用控制器的 Web URL，即使 Web 监听器使用 `--port 0` 或路径前缀也是如此。请一起升级 CLI、控制器和工作进程。`--server` 和 `--runtime-origin` 不再被接受；请把它们从命令和启动脚本中删除。旧版本残留的 `runtime.json` 文件不会被使用，可以删除；当前任何 Garcon 进程都不会读取它们。

在 Linux 和 macOS 上，控制器监听 `<config-dir>/.ipc/cli.sock`，执行器监听 `<config-dir>/executor/.ipc/cli.sock`。这些目录和套接字仅限其所有者访问。每个完整的套接字路径必须放进 **103 字节**以内（包含目录和文件名）；如果放不下，请换一个更短的配置根目录。请使用支持本地 Unix 域套接字的文件系统。原生 Windows 为每个配置根目录、账号和角色使用一个私有的本地命名管道。本地 CLI 连接没有端口发现文件、不记名令牌、代理、重定向或 TCP 回退通道。在容器或 WSL 中，请在端点所在的环境里运行 CLI；仅仅共享一个配置文件夹并不能共享一个活跃的连接。

`auto` 只在恰好存在一个端点时进行选择。如果两个端点都存在，请选择 `--runtime controller` 或 `--runtime executor`，即使其中一个端点已过期或正忙。如果一个都不存在，请启动预期角色的服务或修正配置根目录。显式指定角色只会检查它自己的端点。选定角色之后，如果遇到端点过期、所有者不对、网关拒绝或控制器已断开连接，命令会直接失败，而不是改选另一个角色。崩溃后残留的过期套接字会由该角色的下一个合法进程回收，而不是由 CLI 回收。诊断信息输出到 stderr，不会混进标准输出的 JSON。

每次连接都会验证对端的操作系统身份。CLI 在执行命令之前会捕获本地端点的代次和控制器实例标识。它不会把待执行的操作通过一个替换后的端点发送出去，也不会针对一个新控制器重试。请重新发起一次新的调用以连接当前实例；对于结果不明确的写操作，请按该操作自身的恢复规则处理。

在 Unix 上，`SIGTERM`、`SIGINT`、`SIGHUP` 和 `SIGQUIT` 会请求原生服务器、控制器或执行器有序关闭。重复发送这些信号并不会强制退出进程。在 Windows 上，Ctrl-C 会请求关闭；Ctrl-Break 和关闭控制台窗口不会运行 Garcon 的关闭处理程序。

控制器和执行器会把解析出的 `GARCON_CONFIG_DIR` 和显式的 `GARCON_RUNTIME` 传给提供商子进程和终端。自动生成的后续命令和工单重试前缀也会带上该根目录和显式角色。执行器仍然需要单独的工作区 CLI 授权。不要为了让本地端点可达而放宽提供商的沙箱规则。

运行 `garcon-cli --help` 查看完整的命令和选项参考。
