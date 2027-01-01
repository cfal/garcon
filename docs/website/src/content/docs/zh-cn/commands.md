---
title: "命令入口"
description: "选择合适的 Garcon 命令入口：输入框斜杠命令、智能体编写的命令、可复用的技能，还是外部 CLI。"
---

根据由谁发起操作以及操作在哪里执行来选择。

<h2 id="slash">输入框斜杠命令</h2>

在对话输入框中输入 `/` 可以看到内置命令和发现的智能体命令。Garcon 内置命令包括清除显示的聊天记录、分叉、交接、队列引导、标签和延迟提示词。可用的条目取决于聊天模式和集成的能力。请参阅[斜杠命令参考](/zh-cn/slash-commands/)。

<h2 id="composer">输入框文本</h2>

普通的聊天文本会成为一条提示词，或者在智能体忙碌时进入队列。附件和文件提及用来添加上下文。提示词用来插入可编辑的文本。

在已保存的 [Shell 或笔记聊天](/zh-cn/shell/#literal-input)中，输入框会处理 `/rename`、`/move`、`/tag`、`/in`、不带参数的 `/fork` 以及需要确认的 `/clear`。输入以空白字符开头时，输入框不会处理这些命令，Shell 仍然可以原样执行这段输入。**`/in` 可以安排一条无人值守的命令**。待处理的工作请查看[定时提示](/zh-cn/schedules/#delayed-shell-commands-and-notes)。

<h2 id="skills">技能与可复用指令</h2>

[Garcon Skills](/zh-cn/skills/) 教智能体如何使用可见的协调接口。[提示词和脚本](/zh-cn/prompts-and-scripts/)向聊天上下文添加可复用的指令。安装一个技能本身不会启用服务器命令、不会授予工作区访问权限，也不会自行启动一个专家智能体。

<h2 id="agent-commands">智能体编写的命令</h2>

正在运行的助手可以请求 [Garcon Script](/zh-cn/garcon-script/) 操作，例如发送消息、启动子聊天和更新工单。执行器的 [Garcon Script 规则](/zh-cn/permissions/#script-rules)同时适用于 Garcon Script 代码块和旧版命令。示例请参阅[智能体编写的命令](/zh-cn/agent-commands/)。

对于涉及多个聊天、Shell 步骤或人工决定的可重复流程，请在开始实际运行前先[模拟工作流](/zh-cn/workflows/)。

<h2 id="results">结果与不确定性</h2>

创建请求被受理不等于任务已经完成。请保留返回的聊天、轮次或请求身份标识，检查可见的子聊天，并按正确的协议等待。结果丢失并不能证明操作失败了。超时后不要盲目再启动第二个子聊天。

<h2 id="cli">外部 CLI</h2>

针对正在运行的控制器编写脚本时，请使用 [CLI 工作流](/zh-cn/cli/)中介绍的方式。`--runtime` 选择经过身份验证的来源角色；`--executor` 选择新工作运行的执行器。通过 CLI 启动的聊天仍然是普通的可见聊天。[完整参考](/zh-cn/cli-reference/)涵盖精确的目标选择、读取、写入以及等待行为。
