---
title: "CLI 工作流"
description: "通过 Garcon CLI 发现执行器和模型、启动可见的聊天、等待指定的轮次并检查结果未知的操作。"
---

原生的 Rust CLI 随控制器和执行器一起提供。发布版二进制文件不需要 Bun 或 Rust 工具链就能运行。CLI 通过一个正在运行的控制器来操作普通的可见 Garcon 聊天。请以与控制器或执行器相同的操作系统账号运行 `garcon-cli`。具体的智能体、模型和提供商请通过查询发现，不要猜测它们的 ID。

## 运行角色与执行目标 {#runtime-and-execution-target}

`--config-dir` 选择本地配置根目录。`--runtime controller|executor|auto` 选择经过身份验证的本地来源角色。`--executor local|<uuid>` 选择新工作通过该来源在哪台执行器上运行。这几个选项不可互换。

CLI 通过本地私有 IPC 连接。当恰好只有一个角色提供本地端点时，自动选择才能生效。如果两个都存在，请明确指定角色。在 Docker 中，请在容器内部运行 CLI。请参阅[连接规则](/zh-cn/cli-reference/#connection-rules)。

通过远程网关使用 CLI 时，需要工作进程的 [CLI 规则](/zh-cn/permissions/#cli-rules)允许相应的操作和目标。执行器管理是一个独立的开关。恢复和分叉会保留聊天已保存的执行器，并拒绝另外传入的 `--executor` 选项。

## 发现与启动 {#discover-and-start}

```sh
garcon-cli --runtime controller executor list --json
garcon-cli --runtime controller list agents --json
garcon-cli --runtime controller list models --executor <executor-id> --agent codex --json
garcon-cli --runtime controller start-async \
  --executor <executor-id> --cwd /srv/project \
  --agent codex --model <model-id> 'Review the changes without editing files.'
```

跨执行器启动必须显式提供绝对目标路径 `--cwd`。CLI 不会展开远程的 `~`，也不会在自己所在的机器上检查该路径。加上 `--parent <chat-id>` 可以建立委派关系；它不会继承设置，也不会复制上下文。

`start` 会等待结果返回；`start-async` 则立即返回已受理的聊天 ID 和轮次 ID。两者创建的都是可见的工作。`--json` 输出结构化结果；诊断信息输出到 stderr。请同时保存这两个 ID，以便精确等待指定轮次。

## 恢复与检查 {#resume-and-inspect}

```sh
garcon-cli --runtime controller resume-async <chat-id> 'Check the regression test.'
garcon-cli --runtime controller status <chat-id> --messages 20
garcon-cli --runtime controller wait <chat-id> --turn <turn-id> --json
garcon-cli --runtime controller stop <chat-id>
```

当后续的其他轮次不能满足你的等待条件时，请将 `wait` 与返回的确切轮次句柄一起使用。`resume-async --allow-steer` 允许对支持的活动轮次进行引导。权限审批决定需要当前请求的身份标识；请重新获取最新状态，不要审批一个过期的提示。

### 通过执行器网关恢复聊天 {#resuming-through-an-executor-gateway}

两个恢复命令都需要一个范围内的聊天，获取快照需要**聊天元数据**和**读取对话记录**权限，执行 Run 则需要**启动和恢复聊天**权限。

- `resume-async` 继承已保存的权限，包括 `manualBypass` 和 `bypassPermissions`。加上 `--allow-steer` 时，只有当 Run 处于忙碌状态（返回 409 `SESSION_BUSY`）时才会转为引导（Steer）。引导还需要**控制运行中的聊天**权限。被拒绝的操作会结束本次尝试。
- 同一个智能体的 `resume` 绝不会进行引导。要在保存为上述任一跳过权限检查模式的聊天上启动新轮次，请用 `--permissions` 选择一个受支持的模式。
- 读取回执也需要**控制运行中的聊天**权限。如果在 `start`、`resume` 或带提示词的 `fork` 之后，对同一控制器的轮询失败，执行可能仍在继续。请检查 stderr 上打印的聊天 ID 和轮次 ID，再决定是否重新提交。此时 JSON 标准输出保持为空。

## 命令参考分类 {#reference-families}

| 任务 | 命令 |
| --- | --- |
| 目录查询 | `list agents`、`list models`、`list providers`、提示词和脚本发现命令 |
| 执行 | `start`、`start-async`、`resume`、`resume-async`、`fork`、`fork-async`、`wait`、`status`、`stop` |
| 上下文 | `chats`、`search`、`read`、`export`、`handoff`、`lookup-native-session` |
| 组织管理 | CLI 帮助中说明的重命名、标签、归档和元数据操作 |
| 审批 | `permission-decision`、`permission-answer` |
| 工作记录 | `ticket list/read/create/update/claim/release/close` 及相关操作 |
| [浏览器标签页](/zh-cn/browser/) | `browser open`、`browser snapshot`、`browser release` |
| [定时计划](/zh-cn/schedules/) | `schedule list`、`schedule show`、`schedule history`、`schedule disable` |
| 机器 | `executor list/create/update/connection/wait/enable/disable/delete` 及提供商分配操作 |

完整的示例请参阅 [CLI 参考](/zh-cn/cli-reference/)，或运行 `garcon-cli --help` 查看你所安装版本支持的命令。

## 写操作与重试 {#mutations-and-retries}

在创建执行器、启动聊天或其他写操作的响应丢失后，不要自动重试。请先检查状态。工单变更操作有专门的去重重试身份：请保留打印出的请求 ID、存储 ID、负载内容以及解析出的运行角色。不同的角色或执行器属于不同的授权来源，不会与最初的写操作去重。
