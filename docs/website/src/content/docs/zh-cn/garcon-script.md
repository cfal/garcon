---
title: "Garcon Script"
description: "让助手在聊天中调用 Garcon 函数，试着获取一次聊天身份标识，并排查被拦截的操作。"
---

Garcon Script 让正在运行的助手从聊天中调用 Garcon 函数。发起请求的执行器内置了 Python 求值器，不需要安装系统 Python。每个执行器的 [Garcon Script 规则](/zh-cn/permissions/#script-rules)决定哪些请求会直接执行、需要先询问还是会被拒绝。

## 试一个只读请求 {#try-a-read-only-request}

1. 打开**设置 > 服务器 > 执行器**，在运行该聊天的执行器旁边选择**权限**。本地执行器默认使用**特权**规则。除了“关闭”以外的任何预设都允许调用 `chat_id()`。
2. 在该执行器上打开一个已保存的聊天。如果想要针对当前聊天规则定制的说明，可以通过**更多操作 > 配置前置指令**选择可选的 `Script: all calls` 前置指令。它会列出当前规则允许调用的函数。其他内置的 `Script:` 前置指令则分别针对 Captain、智能体、任务、消息、定时计划、工单、Amp、Manager 和工作流提供专门的说明。
3. 确认执行器处于就绪状态。
4. 请助手用 Garcon Script 返回它自己的聊天 ID。它的回复应该只包含一个像这样的代码块。

```xml
<garcon-script>
return chat_id()
</garcon-script>
```

助手必须把开始标签和结束标签分别放在独立的一行上，并放在 Markdown 围栏代码块之外。这个代码块必须是助手回复的最后一部分，后面不能再有任何工具调用。有些提供商会精简工具调用之前写的文本，而精简后文本中的代码块根本到不了 Garcon。你自己把示例粘贴到输入框里并不会执行它。旧版命令不要和这段代码块放在同一条回复里。被精简的进度更新绝不会执行命令。

## 收集两份独立的审查意见 {#collect-two-independent-reviews}

在一个有待审查提交的 Git 项目中打开一个已保存的聊天。让两位审查者使用的检出目录保持在同一个提交上。把 `run_child_chats` 设为**允许**，或者在**标准**预设下批准启动请求。只要 Garcon Script 开启，列出子聊天、监视轮次和读取它们的结果就都可以使用。

两个子聊天都会在父聊天的项目中全新启动，使用父聊天的智能体和提供商权限模式。下面的示例额外加上了一条限制，把子聊天的 Garcon Script 关掉了。要强制实现只读访问，请使用只读执行环境。仅靠提示词本身不能阻止写操作。

请助手把下面这个代码块运行一次，等两份报告都返回后，合并成一份去重后的发现清单，附带文件位置以及未能覆盖到的范围说明。

```xml
<garcon-script>
scope = "Inspect HEAD with git show HEAD. Read only. Do not edit files or run tests. "
correctness = start_child_chat(
    scope + "Find correctness regressions. Cite files and lines.",
    title="Correctness review",
    script_permissions="off",
)
coverage = start_child_chat(
    scope + "Find missing test cases. Cite files and expected behavior.",
    title="Coverage review",
    script_permissions="off",
)
turns = [correctness, coverage]
watch = watch_child_turns(turns)
return {"turns": turns, "watch_id": watch["watch_id"]}
</garcon-script>
```

每次启动请求被 Garcon 受理后，都会返回一个 `chat_id` 和一个 `turn_id`。请把这两对 ID 以及 `watch_id` 都保留好。监视最长等待一小时，之后会按请求顺序送达这两个结果，附带每个子聊天的标题和它的完整文本。如果两段文本放进一条结果里装不下，两者会分到相同的份额，并各自保留一个 `next_offset` 游标供继续读取。

对于被截断或缺失的报告，让助手用保存的回执调用 `get_child_turn(turn)`。从第 0 字节开始读取，每次把返回的 `next_offset` 作为 `offset` 传回去继续读，直到响应中不再出现 `next_offset` 为止。合并审查发现之前，先检查 `status` 和 `incomplete` 字段。如果有输出缺失，请明确标注出来。如果回执本身丢了，在重新启动任何任务之前，先调用 `list_child_chats()` 查出对应的审查标题和初始轮次 ID。

如果想模拟并重复一套带有明确人工决定的审查流程，请使用[工作流](/zh-cn/workflows/)。

## 操作范围内的任意聊天 {#work-with-any-chat-in-scope}

`start_chat(prompt, **options)` 创建一个独立的聊天。启动、恢复和停止任意聊天都需要 `run_chats` 权限，即使是针对直接子聊天也一样。独立聊天没有父聊天、启动记录或 `ref`。省略 `preambles` 参数会应用它所在项目、智能体和标签对应的默认前置指令。传入 `[]` 表示一个都不用。子聊天默认不带前置指令。

`resume_chat(chat_id, prompt, **options)` 在一个现有聊天中启动新轮次。目标聊天不能是发起调用的聊天本身。切换智能体时，省略的权限模式和推理强度设置只要新智能体支持就会沿用。不支持的设置则采用新智能体的默认值。最终生效的权限模式不能超过调用方的权限模式，即使是继承来的或按默认值选中的也一样。这两个恢复调用都会返回 `{chat_id, turn_id, delivery}`。delivery 取值是 `started` 或 `steered`。它们都接受 `agent_id`、`provider_id`、`endpoint_id`、`model`、`reasoning_effort` 和 `permission_mode` 参数。未指定的设置沿用原值。对正在运行的轮次做引导，请使用 `allow_steer=True` 且不带其他设置参数。接收方会看到发送方的聊天 ID。

两个启动调用都接受 `project_path`、`tags` 和 `endpoint_id`。可以用 `message_title`、`type`、`color` 和 `collapsible` 给启动或恢复的提示词设置展示样式。展示样式只影响对话记录。在调用方项目目录之外启动聊天或更改设置，每次调用都需要一次审批。另一台执行器算另一个项目。切换智能体，或为智能体权限模式无法与调用方比较的聊天提升权限模式，每次调用也同样需要一次审批。处于默认模式的直连 API 智能体之间可以按普通规则互相切换。只有自身在同一执行器上以跳过权限检查模式运行工具的调用方，才能跳过这项额外审批。比调用方权限更宽的模式会被拒绝。

使用 `watch_turns(turns, *, ref?, type?, color?, title?, collapsible?)` 和 `get_turn(turn, *, offset?, limit_bytes?)` 读取执行器范围内任意聊天中的确切轮次。这两个函数都要求 `read_chats` 权限，即使读取的是你自己的子聊天也一样。它们返回的结果格式与子聊天专用函数相同。

`stop_chat(chat_id)` 只停止发起这次调用那一刻正在运行的轮次。它会拒绝针对调用方聊天本身及其所有祖先聊天的调用。队列里等待的消息会被暂停。

## 启动工作流 {#start-a-workflow}

请助手先调用 `list_saved_workflows()`，然后用 `start_child_workflow(workflow=workflow_id, inputs=...)` 启动选中的 ID。它也可以用 `source=` 参数直接提供完整的工作流源码。审批提示弹出时，请审查要执行的命令、位置和权限模式。聊天可以独立于它自己的轮次启动一次工作流运行。用 `list_child_workflows()` 和 `get_child_workflow(run_id)` 跟踪进度，或用 `stop_child_workflow(run_id)` 停止它。

工作流完成时会向启动它的聊天发送一份报告。当失败的步骤、未知结果或启动次数上限导致工作流无法继续推进时，它也会发送一条通知。它提出的问题会静默等待回答。助手可以用 `get_child_workflow` 读取未回答的问题和失败的步骤，用 `answer_child_workflow` 回答问题，并用 `retry_child_workflow` 对符合条件的聊天或命令步骤最多重试两次。运行视图会显示是谁回答的。请在这个运行视图里处理结果未知的尝试、提高启动次数上限，以及审批跳过权限检查或新的目标位置。

## 编写代码块 {#write-a-block}

请使用带有限循环次数和直接函数调用的同步 Python。`chat_id` 参数可以按位置传入（放在第一个位置），其他可选参数请用关键字传入。不支持 import 导入、`await` 或任意的系统访问。只要 Garcon Script 开启，助手就可以用 `return list_child_chats()` 在请求再开子聊天之前先检查已有的工作。

需要可复用的函数和特定角色的指令说明时，请[导入 Python 前置指令](/zh-cn/preambles/#shipped-preambles)。函数签名和限制请参阅[函数参考](https://github.com/cfal/garcon/blob/main/docs/garcon-script-reference.md)。

## 回复另一个聊天 {#respond-to-another-chat}

用 `chat_status(chat_id=target)["pending_requests"]` 查看待处理的智能体请求。在使用 `answer_permission(target, request_id, "allow")` 允许或用 `"deny"` 拒绝之前，请先检查工具输入。对于问题，使用 `answer_question(target, request_id, answers)`，每个问题对应数组中的一个条目，里面包含 `question_id` 和 `option_ids`。如果 `free_text` 为 true，可以传入 `text` 并给空选项列表。如果 `notes` 为 true，可以在已选选项之外附加 `notes`。如果请求状态已经变化，请重新获取最新状态。

## 如果请求卡住了 {#if-a-request-stalls}

检查执行器的 [Garcon Script 规则](/zh-cn/permissions/#script-rules)、待审批请求以及执行器的批量数据连接。规则设为**询问**时会在聊天中等待决定，而无人值守的轮次无法回答“询问”提示。指定另一台机器上聊天的请求需要更大的 Garcon Script 范围。被拒绝的代码块末尾会附上指向执行器权限设置的链接。结果未知可能意味着更改已经发生了。在重复写操作或改用旧版命令之前，请先检查目标聊天、工单或定时计划。通过校验的代码块在聊天中显示为“**执行 1 个 garcon-script**”行，并附带长度受限的结果摘要。在分享链接、导出文件和 CLI 读取结果中，脚本源码都会被隐去。
