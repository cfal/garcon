---
title: "连接一台机器"
description: "使用 TLS、私有凭据、就绪检查和可选的 CLI 规则，以任意一种方向连接 Garcon 工作进程。"
---

两端请配置相同构建版本的 Garcon。连接 URL 里含有密钥：切勿把它们放进提交、截图、智能体对话记录、命令参数或常规日志中。

## 选择连接方向 {#choose-a-direction}

| 连接方向 | 适用场景 |
| --- | --- |
| [工作进程 → 控制器](#worker-connects-outward) | 工作进程能连到控制器，但不接受外部主动连入。 |
| [控制器 → 工作进程](#controller-connects-to-a-listener) | 工作进程拥有一个控制器可以稳定访问到的地址。 |

箭头表示由哪台机器发起连接。连接建立后，数据双向传输。

## 准备控制器 {#prepare-the-controller}

对于位于 TLS 代理后面的控制器，请显式设置它的公开 URL。如果挂载在某个子路径下，请把两个值一致地配置好：

```sh
garcon-controller \
  --base-path /garcon \
  --public-url https://controller.example.com/garcon/
```

这样可以在控制器主机上保留默认的回环地址绑定供本机代理转发。对于容器部署或单独的代理主机，请绑定到可达的网络接口，并限制对后端端口的直接访问。代理上必须保留路径前缀，并且必须支持向执行器端点同时建立两个 WebSocket 升级连接。仅靠转发请求头不会配置 Garcon 的公开地址。

## 工作进程主动向外连接 {#worker-connects-outward}

1. 打开**设置 > 服务器 > 执行器**，添加一个连接到控制器的执行器。
2. 把生成的完整连接 URL 保存在工作进程上的一个私有文件或服务密钥配置中。URL 末尾带有 `#secret=...` 片段。
3. 在环境变量中带上这个凭据来启动工作进程，不要使用 `--connect` 参数：

```sh
GARCON_CONTROLLER_URL="$(cat /private/controller-connection-url)" \
garcon-executor \
  --config-dir "$HOME/.garcon" \
  --project-base-dir /srv/repos
```

如果想在控制器上导出 URL 而不把它打印到屏幕上，请用实际的执行器 ID 运行 `garcon-cli executor connection <executor-id> --output ./worker-connection.txt`。请通过私有方式把生成的新文件传输到工作进程。该命令会拒绝覆盖已经存在的文件。

凭据文件请设置 `0600` 权限，并放在受信任的操作者账号下。Garcon 会在启动提供商和终端子进程之前读取并移除这个环境变量，但特权进程和服务诊断工具仍然可以查看初始环境。

## 控制器连接监听器 {#controller-connects-to-a-listener}

用工作进程账号可读取的证书和私钥文件启动工作进程：

```sh
garcon-executor --listen 19781 --bind-address 0.0.0.0 \
  --tls-cert /private/fullchain.pem --tls-private-key /private/key.pem \
  --config-dir "$HOME/.garcon" --project-base-dir /srv/repos
```

手动查看现有的监听器凭据 URL：

```sh
garcon-executor connection-url \
  --config-dir "$HOME/.garcon" \
  --advertise-url wss://worker.example.com:19781/executor
```

把这个 URL 粘贴到一个**控制器连接到执行器**类型的条目里。显示凭据的命令不会启动工作进程，也不会创建凭据。它的标准输出包含敏感信息。请把通配符绑定地址替换为可达的主机名。

在受保护的 TLS 代理后面，请用 `--no-tls` 代替两个 TLS 标志，只允许代理访问未启用 TLS 的监听器，并将对外公布的地址设为外部 `wss:` URL。不要把 TLS 标志和 `--no-tls` 混用。证书续期后需要重启工作进程。

## 验证连接 {#verify-the-connection}

在“执行器”页面确认它已就绪。测试目标机器上的目录浏览，查看它的模型目录，然后在目标文件夹里启动一个无害的小任务。主连接和批量数据连接的健康状况是分开的；如果聊天正常但文件或 Git 不行，请同时检查两者的状态。

每个连接都强制使用 Noise 共享密钥加密，包括 `ws:` 连接。TLS 则额外保护外层传输元数据和证书身份。不要把“跳过证书验证”当成主机名填错或缺少 CA 时的日常解决办法。请参阅[安全](/zh-cn/security/)。

要检查正在运行的应用，请[用手机预览远程的改动](/zh-cn/browser/#preview-a-remote-change-from-your-phone)。让开发服务器继续绑定在工作进程的 localhost 上，并在该工作进程所在的机器上打开浏览器标签页即可。

## CLI 授权 {#cli-grants}

在**设置 > 服务器 > 执行器**中，点击远程工作进程旁边的**权限**链接，打开 **CLI 规则**。除非运行在工作进程账号下的进程确实需要执行 Garcon CLI 命令，否则请保持**关闭**。该工作进程的 Garcon Script 规则也在同一页面编辑，并且与 CLI 规则相互独立地生效。

| 预设 | 操作权限 |
| --- | --- |
| 关闭 | 拒绝工作进程的 CLI 访问。这是新执行器的内置默认值，在此状态下它仍然可以运行远程智能体。 |
| 只读 | 允许读取聊天元数据、对话记录、工单和定时计划。 |
| 特权 | 允许除**工作区维护**以外的所有操作，并关闭**允许管理执行器**。 |
| 管理 | 允许所有操作。 |
| 自定义 | 把每项操作设为**允许**或**拒绝**。编辑某个预设下的规则会自动切换到自定义。 |

每个预设还会与 **CLI 可在哪里操作？** 下的一个范围组合使用。

| 范围 | 对已知目标的直接操作 | 聊天列表和搜索 | 共享定时计划 |
| --- | --- | --- | --- |
| 仅此执行器 | 来源执行器 | 来源执行器 | 超出范围 |
| 按 ID 直接访问其他执行器 | 任意执行器 | 来源执行器 | 超出范围 |
| 所有执行器及共享搜索 | 任意执行器 | 所有执行器 | 遵循定时计划及相关授权规则 |

运行 CLI 的执行器就是来源，这些规则只属于那一个工作进程。**仅此执行器**把以执行器为目标的聊天操作限制为该工作进程自己的聊天。**按 ID 直接访问其他执行器**还允许操作任意机器（包括本地执行器）上的已知聊天或执行器，而列表和搜索仍只在该工作进程上进行。**所有执行器及共享搜索**还会跨执行器列出和搜索聊天。每项操作仍然需要其自身的规则设为**允许**。另外单独授予、没有执行器目标的操作（例如读取和更新工单），在任何范围下都能触达整个工作区的数据。新执行器的内置默认是所有操作都被拒绝，且范围为**仅此执行器**。执行器设置中的**默认设置**决定新执行器会获得什么规则。本地 CLI 是独立的，它使用与控制器的私有连接，没有 CLI 规则。

在允许**启动和恢复聊天**的情况下，工作进程可以通过 `resume-async` 在范围内的聊天上启动轮次，并使用该聊天保存的 `manualBypass` 或 `bypassPermissions` 模式，即使**答复提供商权限请求**和**控制运行中的聊天**都被拒绝也可以。这两个恢复命令还都需要**聊天元数据和片段**和**读取对话记录**权限。引导轮次和读取回执则需要**控制运行中的聊天**权限。请参阅[通过网关恢复聊天](/zh-cn/cli/#resuming-through-an-executor-gateway)。

**允许管理执行器**是一个独立的开关，默认关闭。没有它，工作进程就不能显示连接凭据或分配提供商。请参阅[权限边界](/zh-cn/permissions/#keep-boundaries-explicit)和 [CLI 目标选择](/zh-cn/cli/#runtime-and-execution-target)。

## Docker 工作进程 {#docker-workers}

请使用代码仓库中独立的 `docker-compose.executor.yml`，配合 Compose 2.30 或更高版本、一个私有的 `executor.env` 文件以及独立的工作进程数据卷。不要把它与控制器的 Compose 文件合并使用，也不要共享数据卷。[Docker 工作进程](/zh-cn/executor-docker/)页面提供了两个方向完整的配置示例。
