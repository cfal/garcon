---
title: "部署与网络"
description: "通过 HTTPS 安全地对外暴露 Garcon，保留 URL 前缀和 WebSocket 升级支持，并配置控制器和工作进程的公开地址。"
---

请在你信任的一台机器上运行控制器，然后只对外暴露浏览器和工作进程确实需要的端点。Garcon 是一个默认开启身份验证的单用户工作区。

## 本地与远程访问 {#local-and-remote-access}

控制器默认监听 `127.0.0.1:8080`。如果反向代理与控制器在同一台主机上，请保留这个回环地址绑定。对于容器部署或独立服务器上的受保护代理，请绑定到可达的网络接口，并用防火墙或网络规则限制对后端端口的直接访问。

```sh
garcon-controller --bind-address 127.0.0.1 --port 8080 \
  --public-url https://garcon.example.com
```

在开放公网访问之前，先通过回环地址完成账号初始化设置。然后确认能通过公开 URL 正常登录。远程浏览器访问请使用 HTTPS。对于面向互联网开放的服务器，切勿使用针对受信任本地地址的身份验证绕过设置。

## 反向代理 {#reverse-proxy}

Garcon 使用普通 HTTP 加上 WebSocket 升级。完整的代理必须同时转发浏览器用的 `/ws` 和执行器端点，而不只是首页。远程执行器会针对主控制连接和批量数据连接向同一个端点建立两个并发套接字连接。

对于已经配好 TLS 的 nginx，请在 `http` 上下文中定义升级映射：

```nginx
map $http_upgrade $connection_upgrade {
    default upgrade;
    '' close;
}
```

在 HTTPS 的 `server` 块内保留路径并转发升级请求头：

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

这些配置提示词假定证书签发、HTTP 到 HTTPS 跳转和访问控制已经单独配置好了。转发请求头不会决定 Garcon 的公开 URL；请显式设置 `--public-url`。

要在单个受信任的 nginx 代理后面按客户端地址限流，请在 location 块中加入下面几行指令，并在启动控制器时加上 `--trust-proxy`。只有在客户端无法直接访问后端、且代理会覆盖这两个请求头的情况下，才可以开启它。

```nginx
proxy_set_header X-Forwarded-For $remote_addr;
proxy_set_header X-Real-IP $remote_addr;
```

这里的请求体大小上限与 Garcon 默认的 50 MiB 请求上限一致（`GARCON_MAX_REQUEST_BODY_SIZE=52428800`）。如果你修改了 Garcon 的这个设置，请同步调整代理的限制。nginx 默认的 1 MiB 限制可能会在 Garcon 收到请求之前，就以 HTTP 413 拒绝附件上传和文件保存；Garcon 自身的单附件大小限制仍然照常生效。

## 路径前缀 {#path-prefixes}

同一个构建好的应用无需重新构建就能运行在嵌套挂载路径下：

```sh
garcon-controller --base-path /tools/garcon \
  --public-url https://garcon.example.com/tools/garcon/
```

使用 `location /tools/garcon/` 配合 `proxy_pass http://127.0.0.1:8080`（注意 `proxy_pass` 末尾不要带斜杠）。请保留原始前缀，不要剥离它或改写响应正文。不带末尾斜杠的挂载地址会重定向到带斜杠的形式，并保留查询参数。访问配置挂载路径之外的请求会返回 404。

公开 URL 的路径部分必须与基础路径一致。转发请求头不会被用来推断路径重写。请通过 Garcon 运行生产构建版本，而不是通用静态服务器或 `vite preview`，因为运行时挂载路径是由 Garcon 注入的。

每个站点源（origin）只对应一个 Garcon 实例。URL 前缀并不能隔离浏览器存储。把安装实例迁移到另一个前缀下时，请关闭它的标签页并清除旧的 Service Worker 和站点数据。这会清除浏览器本地的偏好设置和草稿，但不会清除服务器上的聊天。

## 工作进程网络 {#worker-networking}

执行器的公开 URL 可以使用自定义路径和查询字符串。请把两类 WebSocket 升级请求都路由到对应的内部路径。主动连接控制器的工作进程，需要能访问配置挂载路径下的 `/executor/<executor-id>`。主动连接监听工作进程的控制器，则访问该工作进程的 `/executor` 端点或其配置的代理路径。不要为了连接一个工作进程就把不相关的控制器路由暴露到公网。

请保持 TLS 证书验证处于开启状态。对于位于 TLS 终止点之后的工作进程，只在它受保护的后端一侧使用 `--no-tls`，对外公布的地址则使用外部 `wss:` 端点。Noise 加密不能保护浏览器 HTTP 流量，也不能隐藏外层传输元数据。请参阅[连接一台机器](/zh-cn/executors/connect/)。

## 验证部署是否成功 {#verify-a-deployment}

通过公开 URL 测试登录、普通聊天、交互式终端和一次文件读取。连接一个工作进程，并同时检查主连接的就绪状态和批量数据连接健康状况。刷新一个较深的应用内 URL。分发分享链接和接入链接之前，请检查生成的链接是否带有正确的协议、主机名和路径前缀。
