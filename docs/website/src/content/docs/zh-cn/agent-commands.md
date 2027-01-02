---
title: "智能体编写的命令"
description: "了解 Garcon 在对话流内处理的智能体请求：身份查询、消息、委派工作、定时计划和持久工单。"
---

新的助手请求请使用 [Garcon Script](/zh-cn/garcon-script/)。通过**更多操作 > 自动片段**选择对应的内置脚本，或选择 `All calls` 以获取针对该聊天当前规则定制的说明。现有集成仍可能发出旧版 XML 命令。输入框斜杠命令和外部 CLI 有各自的入口。

## 放置位置与控制规则 {#placement-and-controls}

请助手输出一个完整的 `<garcon-script>` 代码块，独占几行，放在 Markdown 围栏代码块之外。该代码块必须是助手回复的最后一部分，后面不能再有任何工具调用。有些提供商会精简工具调用之前写的文本，而精简后文本中的代码块根本到不了 Garcon。旧版请求请放在单独的消息中，同样放在助手回复的最后，后面不带任何工具调用。被精简的进度更新绝不会触发命令执行。旧版命令和 Garcon Script 操作共用执行器的 [Garcon Script 规则](/zh-cn/permissions/#script-rules)。只要 Garcon Script 处于开启状态，`chat_id()` 和 `garcon-get-chat-id` 都可以使用。排查较旧的片段问题前，请先检查这些规则。

## 身份与消息 {#identity-and-messages}

使用 `chat_id()` 获取当前聊天的身份。向现有接收方发送消息使用 `send_message(recipients, body)`。在透露项目上下文之前，请先核实目的地。子聊天可以使用 `reply_parent(body)` 向其父聊天汇报。

接收方智能体会在单独的 `<garcon-message>` 块中读取每条消息、回复或恢复聊天时的提示。块中会包含发送方的聊天 ID 和已保存的聊天标题（如有）。回复时，可分别使用 `hide_chat_id=True` 和 `hide_name=True` 从智能体收到的内容中省略 ID 和标题。用户仍能看到谁发出了回复。

## 委派工作 {#delegated-work}

请求一项有明确边界、范围和预期结果的审查任务。获得权限后，助手可以按如下方式请求创建一个全新的子聊天。

```xml
<garcon-script>
child = start_child_chat(
    "Review the parser diff without editing files.",
    preambles=["task:report"],
    script_permissions={"reply_parent": "allow"},
)
return child["chat_id"]
</garcon-script>
```

启动新的子聊天前，先用 `list_child_chats()` 检查现有的直接子聊天。后续追问使用 `resume_child_chat(chat_id, prompt)`，需要停止工作但保留聊天时使用 `stop_child_chat(chat_id)`。复制历史记录需要单独授权，且不会改动项目文件。

对于没有父聊天的独立聊天，使用 `start_chat(prompt)`。继续一个现有聊天使用 `resume_chat(chat_id, prompt)`，并检查返回的 `delivery` 字段。随恢复请求提供的 `permission_mode` 只作用于一个轮次。如果在恢复时切换了智能体，Garcon 则会保存该模式。其他执行器上的子聊天无法在默认的“仅此执行器”范围内使用 `reply_parent`。

开始和恢复返回的是受理回执 `chat_id`，而不是完成。让子聊天通过 `reply_parent` 发送简短结果，然后使用裸 `return`。使用 `chat_status` 和 `read_chat(chat_id, limit=3, text_limit=200)` 检查进度：running 表示仍在工作；`last_turn` 表示失败或中断；没有该字段的 idle 表示已完成或正在等待。如果智能体记录了错误行，其中会说明原因。使用 `read_chat` 查看完整回答。沉默不能说明任何问题：崩溃或使用限制不会通知任何人。

如需两份独立的审查和一份合并报告，请参阅[收集两份独立的审查意见](/zh-cn/garcon-script/#collect-two-independent-reviews)。

## 定时计划与工单 {#schedules-and-tickets}

要通过 Python 创建[定时提示](/zh-cn/schedules/)，所有写入操作都需要 `schedules` 规则。对于[工单](/zh-cn/tickets/)，在做出依赖修订版本的更改（例如认领）之前，请先读取工单记录。

## 结果与未知结果 {#results-and-unknown-outcomes}

请求被受理不等于已经完成。请将结果与所请求的子聊天对应起来。使用 `reply_parent` 获取子聊天结果，并使用 `read_chat` 检查最新回答或错误。对于不带 `async="true"` 的旧版 `<garcon-start-agent>` 或 `<garcon-resume-agent>`，Garcon 最多等待子聊天轮次一小时，然后报告 `result-unavailable`（`receipt-unavailable`）。可用输出的返回可能是尽力而为的；删除或重新加载父聊天，以及控制器重启，都可能打断待处理的回调，但不会撤销子聊天已经完成的工作。

当结果未知时，在发起新的启动请求之前，请先检查已有的工作。新的请求可能会创建第二个子聊天。当自动化流程需要精确跟踪完成状态时，[CLI](/zh-cn/cli/) 会提供精确的轮次句柄。
