---
title: "智能体集成"
description: "在原生编码智能体、直连聊天和 Shell 之间做选择，包括在对应执行器上本地安装和按能力提供控件。"
---

先选择执行器，再选择智能体。机器上必须装有该智能体的可执行文件、原生登录凭据和项目工具链。可用的模型、权限模式、推理强度控件、附件和会话操作都由 Garcon 的实时目录决定。

## 集成选项 {#integration-choices}

| 集成 | 设置位置 | 执行方式 |
| --- | --- | --- |
| Claude Code | 设置 > 服务器 > 提供商 | 原生 Claude 会话，使用登录凭据或兼容的 Anthropic Messages 端点 |
| Codex | 设置 > 服务器 > 提供商 | 原生 Codex 会话，使用登录凭据或兼容的 Responses 端点 |
| Google Antigravity | 设置 > 服务器 > 提供商 | Antigravity CLI，配合 Google 登录或 Gemini API 密钥 |
| Cursor Agent | 设置 > 服务器 > 其他智能体 | 执行器本地的 Cursor CLI 及其身份验证 |
| OpenCode | 设置 > 服务器 > 其他智能体 | 执行器本地的 OpenCode 配置和提供商 |
| Amp | 设置 > 服务器 > 其他智能体 | 执行器本地的 Amp CLI 及登录 |
| Factory Droid | 设置 > 服务器 > 其他智能体 | 执行器本地的 Factory CLI 及登录 |
| Vercel fx | 设置 > 服务器 > 其他智能体 | 执行器本地的 fx CLI、登录和模型配置 |
| Pi | 设置 > 服务器 > 其他智能体 | 执行器本地的 Pi CLI 及配置 |
| 直连聊天 | 设置 > 应用 > 行为 > 允许直连聊天（默认关闭），然后进入“设置 > 服务器 > 提供商” | 直接进行模型对话，不带原生编码智能体的工具会话 |
| Shell | 创建聊天时选择 Shell | 执行器上的 Shell 命令或笔记；执行命令不需要模型凭据 |

官方容器已包含这些原生 CLI。对于预编译套件和源码构建，请在每个执行器上安装你需要的 CLI，并检查服务账号的 `PATH`。**其他智能体**显示每项集成的状态和登录命令，而不是启用开关。对于没有托管登录操作的智能体，请在执行器上的终端里以运行 Garcon 的同一个操作系统账号登录。

## Claude Code {#claude-code}

请使用 Claude Code 2.1.238 或更高版本。`CLAUDE_BINARY` 可覆盖可执行文件的查找。“提供商”页面显示原生身份验证状态和登录控件。自定义端点必须使用兼容的 Anthropic Messages 协议；Chat Completions 端点不能与其互换使用。

上下文窗口后缀（例如 `[200k]`）取决于所配置的 Claude 版本和模型。请以实时目录为准，不要自行编造后缀。请参阅[提供商与模型](/zh-cn/providers/#claude-context-windows)。

在当前的 Claude 模型上，进度更新会以思考区块（thinking block）的形式到达。Garcon 只有在同一个响应中同时满足以下全部五个条件时，才将其视为进度更新：思考显示模式为 `updates`；请求 ID 以 `req_` 开头；模型名称以 `claude-` 开头；该区块的签名至少包含一个非空白字符，且区块文本也至少包含一个非空白字符。来自其他提供商的推理内容仍按推理内容处理，除非某个网关同时模仿了全部五个条件。Amazon Bedrock 以及会丢弃请求 ID 的网关不受影响：它们的思考区块仍是推理内容。会把请求改写为要求思考摘要的网关，可能会使这些摘要显示为进度更新。

## Codex {#codex}

请使用 Codex 0.180.0 或更高版本。在目标执行器的“提供商”中连接 Codex。`GARCON_CODEX_CLI` 可覆盖原生可执行文件。自定义提供商要求兼容 Responses 的端点。请从目录中查询推理强度和权限的取值；并非每个模型都接受所有推理强度。

在改用更严格的权限模式之前，请先停止以完全访问权限运行的 Codex 轮次。

Codex 通过 Garcon 暴露原生压缩功能。从原生会话重新加载会读取该智能体存储的会话；它不会获取另一台机器上的登录凭据或文件。

## Google Antigravity {#google-antigravity}

在执行器上安装 Antigravity CLI（`agy`）。通过“提供商”登录，或在该机器上设置 `GEMINI_API_KEY`。如果可执行文件不在服务账号的搜索路径中，请设置 `GARCON_ANTIGRAVITY_BINARY`。`GARCON_ANTIGRAVITY_AUTH_METHOD` 在存在密钥时默认为 `gemini-api-key`，否则为 `oauth-personal`。其他登录方式请参阅[配置](/zh-cn/configuration/#native-executables-and-environment)。

## Cursor Agent {#cursor-agent}

在执行器上安装 Cursor Agent 并在其 CLI 中登录。`GARCON_CURSOR_BINARY` 可覆盖查找结果；`CURSOR_API_KEY` 可提供原生 API 密钥。控制器上的浏览器登录不会配置远程 CLI 的环境。

## OpenCode {#opencode}

在执行机器上安装 OpenCode 并配置它的提供商。它的原生配置和会话数据库保留在执行器本地。OpenCode 提供原生压缩功能。在改用更严格的权限模式之前，请先停止处于“跳过权限检查”或“接受编辑”模式下的轮次。在 Docker 中，请保留它的 XDG 数据和状态卷，不要想当然地认为宿主机的配置目录已被挂载。

## Amp {#amp}

在执行器上安装 Amp 并登录其 CLI。`AMP_BINARY` 可以选择另一个可执行文件。当前的 Amp 集成只声明支持跳过权限检查；不要由此推断 Garcon 会为它提供与其他集成相同的计划、审批或端点控制。

## Factory Droid {#factory-droid}

在执行器上安装 Factory Droid 并登录其原生 CLI。`FACTORY_BINARY` 可覆盖其可执行文件。请把它的原生凭据和历史记录保留在执行账号下，包括 Docker 中独立的工作进程卷。

## Vercel fx {#vercel-fx}

在目标执行器上安装 [Vercel fx v0.0.20](https://github.com/vercel-labs/fx/releases/tag/v0.0.20)，并运行 `fx login` 或配置模型连接。如果有另一个同名程序，请设置 `GARCON_FX_BINARY`。官方容器已包含 fx。

聊天接受文本，并以 fx 的 `ask` 模式运行。你可以批准工具、引导正在运行的轮次、停止它以及恢复会话。**从原生历史记录重新加载**需要 v0.0.20 版本，并且需要对该会话的独占访问。分叉使用 Garcon 的对话记录，并保持原生会话原样不动。“自动化”设置中的单次生成任务请选择其他智能体。

## Pi {#pi}

在执行器上安装 Pi 并在其原生 CLI 中配置凭据。`GARCON_PI_BINARY` 或 `PI_BINARY` 用于选择它的可执行文件。`PI_CODING_AGENT_DIR` 更改默认的 `~/.pi/agent` 数据目录。`PI_CODING_AGENT_SESSION_DIR` 只覆盖会话目录。如果替换或迁移后仍需要原生历史记录，请保留这个位置。

Pi 没有审批步骤，因此在每种权限模式下，它的工具都以运行执行器的那个账号的权限运行。

## 直连聊天与 Shell {#direct-chat-and-shell}

直连聊天使用已配置的 OpenAI Responses、OpenAI Chat Completions 或 Anthropic Messages 端点进行对话。它不是运行项目工具的原生智能体。[本地模型](/zh-cn/local-models/)通过所选执行器使用兼容的端点。

[Shell 与笔记](/zh-cn/shell/)提供有记录的命令轮次和笔记，不需要编码智能体会话。Shell 发现在 Linux 和 macOS 上可用，在 Windows 执行器上不可用。AI 自动标题生成是一项独立设置，仍可能调用模型。

## 验证集成是否可用 {#verify-an-integration}

选择机器和智能体，确认列表中出现了模型，然后在一个已知项目中提交一个只读任务。如果失败，请在该机器上的终端里检查可执行文件、登录状态、端点分配和项目工具。本地执行器上一次成功的 CLI 登录，并不能证明同一个集成在远程也能正常工作。
