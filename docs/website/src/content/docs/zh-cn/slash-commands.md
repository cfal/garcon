---
title: "斜杠命令参考"
description: "查询 Garcon 内置的斜杠命令，涵盖上下文管理、分叉、定时计划、重命名、排序、标签、引导和片段插入。"
---

输入框中的斜杠命令由 Garcon 或所选的具体集成处理。它们与 [Garcon Script](/zh-cn/garcon-script/) 代码块以及外部 CLI 是不同的入口。

## 内置命令一览 {#built-in-reference}

| 命令 | 作用 |
| --- | --- |
| `/clear` | 仅限 Shell 和笔记：确认后移除显示的台账历史记录，不撤销已执行的命令 |
| `/compact [instructions]` | 在集成支持时请求执行原生上下文压缩 |
| `/fork` | 使用集成支持的能力对当前对话进行分叉 |
| `/handoff <prompt>` | 带着准备好的压缩上下文在新聊天中继续 |
| `/in <duration> <prompt>` | 在当前已启动的聊天中定时发送一条提示词 |
| `/rename <title>` | 重命名当前聊天 |
| `/move top` 或 `/move bottom` | 在手动排序模式下把聊天移到所在分区的顶部或底部 |
| `/tag add <tag>...` 或 `/tag rm <tag>...` | 添加或移除一个或多个以空格分隔的聊天标签 |
| `/steer <guidance>` | 在集成支持时引导当前正在进行的轮次 |
| `/st <guidance>` | `/steer` 的别名 |
| `/snippet <short-name> [arguments]` 或 `/s <short-name> [arguments]` | 把已保存的命名片段展开到输入框中 |

菜单会根据具体能力和聊天模式变化，也会显示发现的智能体命令和技能。同名的内置命令优先于发现的命令；仅凭菜单里出现了某个条目，并不能证明每种运行环境都支持它的操作。

## 压缩与交接 {#compaction-and-handoff}

请查看所选集成是否支持原生压缩。如果不支持，请使用交接来带着较少的上下文继续对话。

需要换到新会话继续时，使用交接可以准备一份上下文有边界的延续对话。压缩和交接都不会复制项目文件。在输入框中更改执行器，走的是[交接](/zh-cn/executors/handoffs/)页面说明的显式目标迁移流程。

## 时长与字面输入 {#timing-and-literal-input}

`/in` 接受按顺序排列的 `d`、`h` 和 `m` 单位，范围从 1 分钟到 365 天，并且要求聊天已经启动（非草稿）。周期任务和暂停/恢复控件请使用定时提示编辑器。

在已保存的 Shell 和笔记聊天中，输入框识别 `/rename <title>`、`/move top|bottom`、`/tag add|rm <tags>`、`/in <duration> <text>`、不带参数的 `/fork` 以及需要确认的 `/clear`。必须从小写命令名开始并位于第 0 列。命令名与参数之间用 ASCII 空白字符分隔。`/fork` 和 `/clear` 后面只允许有末尾空白字符。

前导空白字符会绕过输入框命令处理。`/fork text`、`/compact` 和 `/steer` 这类其他写法会作为普通输入透传。Shell 会把 `/md ` 和 `/markdown ` 当作标准输出格式化前缀处理。请参阅 [Shell 输入说明](/zh-cn/shell/#literal-input)。

**`/in` 保存的是一条可在无人值守时运行的单次输入**。在每种聊天模式下，如果聊天正忙、有待处理输入或队列已暂停，它都会跳过本次运行。设置定时之前，请先查看[延迟命令与笔记](/zh-cn/schedules/#delayed-shell-commands-and-notes)。

关于排队、引导和停止三者区别的完整解释，请参阅[轮次运行控制](/zh-cn/queues-and-steering/)。
