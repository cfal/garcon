---
title: "查找聊天"
description: "从搜索打开聊天或工作流运行，用元数据筛选器收窄侧边栏列表，并在对话记录中搜索实际说过的内容。"
---

想打开某个聊天或工作流运行、想收窄侧边栏显示，或者想找到对话里实际说过的某句话，分别对应搜索、聊天筛选器和对话记录搜索三种功能。筛选器与对话记录搜索是两种独立的操作，输入参数和存储要求各不相同。

## 从搜索打开聊天或运行 {#open-a-chat-or-run-from-search}

点击侧边栏顶部的搜索按钮，或在聊天处于活动状态时按 Primary+S。输入关键词时，结果列表会把匹配的聊天和[工作流运行](/zh-cn/workflows/#runs-in-the-sidebar)放在一起显示。选中一个结果，或在当前高亮行上按 Enter，即可在主窗格中打开那个聊天或运行。随后这条查询条件会继续收窄侧边栏列表，直到你清除它。上下方向键用于移动高亮行。按 Escape 会关闭搜索并丢弃刚输入的关键词，而侧边栏保持它当前的筛选条件。

排序菜单提供**最佳匹配**、**最近活动**和**创建时间**三种排序方式。开启[对话记录搜索](#enable-transcript-search)后，如果某个聊天的对话内容匹配，它也会出现在结果中并附带一段匹配片段，打开时会直接定位到那条消息。标记为**在搜索对话框中显示**的已保存搜索会作为胶囊按钮出现在结果上方。

## 筛选聊天列表 {#filter-the-chat-list}

查询条件会把侧边栏收窄到匹配的聊天和运行。已保存的搜索可以通过侧边栏上的胶囊按钮或侧边栏的**更多操作**菜单应用；点击聊天行上的一个标签也会把它加入当前查询。列表上方的横幅会显示当前生效的查询条件，横幅上的关闭按钮可以清除它。

按标题和元数据搜索。包含空格的值请用引号括起来；在同一个运算符内用竖线表示多个备选值：

```text
tag:review agent:claude|codex is:!archived
title:"release candidate"
parent:1785337200123456
project:api status:unread
```

支持的元数据运算符包括 `title:`、`tag:`、`agent:`、`model:`、`project:`、`id:`、`parent:`、`source:`、`status:active`、`status:unread` 以及 `is:` 分组。`is:!archived` 排除已归档聊天。重复的标签条件会叠加约束（取交集）；单个条件组内的竖线表示多个备选值。

常用的筛选条件请保存下来供以后重复使用，不必每次重新拼写。无效的运算符取值应当去修正，不要想当然地认为系统会忽略它们。`is:` 接受 `pinned`、`normal` 或 `archived`，前面可以加上 `!` 前缀表示排除该分组。

时间边界请使用 `created-before:`、`created-after:`、`updated-before:` 和 `updated-after:`。取值可以是日历日期（表示 UTC 零点）或带秒数和显式时区的完整时间戳：

```text
tag:review created-after:2026-10-01 updated-before:2026-10-20T12:00:00Z
```

关于词组、单词、字面串和前缀四种查询模式、排序方式、分页以及有边界的结果读取，请参阅 [CLI 搜索参考](/zh-cn/cli-reference/#search-and-chat-history)。

## 查找工作流运行 {#find-workflow-runs}

[工作流运行](/zh-cn/workflows/#runs-in-the-sidebar)与聊天共用列表，并接受同一套查询语法。`workflow:` 匹配所有运行，`workflow:release` 匹配名称中包含该文字的运行，`workflow:"Release notes"` 匹配名称完全等于该名称的运行，而 `workflow:id:<id>` 按已保存工作流的稳定身份匹配，不受改名和版本更新影响。加上 `is:archived` 可以把已归档的运行也包含进来。

`title:`、`project:`、`status:`、`is:`、`id:` 以及时间筛选条件同样适用于运行，纯文本则按运行的名称和项目路径匹配。`parent:` 匹配某个聊天下的聊天和运行。`tag:`、`agent:`、`model:` 和 `source:` 只匹配聊天。对话记录命中属于聊天，因此只有运行自己的摘要匹配时才会显示该运行。“工作流”中的**查看运行**会把侧边栏筛选条件设为某个已保存工作流对应的运行列表。清除搜索条件即可恢复合并显示的列表。

## 开启对话记录搜索 {#enable-transcript-search}

打开**设置 > 服务器 > 常规**并开启对话记录搜索。它默认是关闭的。给已保留的内容建立索引需要时间；在断定某个短语不存在之前，请先检查索引进度以及失败或不受支持条目的情况。

搜索支持词组、单词和字面查询，支持按相关度或时间排序。结果会指向对话记录中持久保存的位置，而不只是把聊天打开到最新一条消息。

对话记录搜索按空格和标点切分文本，因此在中文和日文里，每一段连续不断的字符会被当成一个“词”。用三个或更多字符搜索时，会找到以这些字符开头的连续词段。少于三个字符的搜索或加了引号的搜索，只匹配与该输入完全相等的词段。

关闭对话记录搜索会删除它的索引。这不会删除聊天或提供商的原生历史记录。清除或删除对话记录内容也会改变今后能够搜到的范围。

## 从 CLI 搜索 {#search-from-the-cli}

请针对目标控制器配置运行：

```sh
garcon-cli --runtime controller transcript-search enable
garcon-cli --runtime controller transcript-search status --json
garcon-cli --runtime controller search '"version bump"' --json
garcon-cli --runtime controller read <chat-id> <ordinal> -B 5 -A 5 --transcript-view-id <view-id>
```

用返回的聊天 ID、消息序号和对话记录视图 ID 来读取有边界限制的上下文。已保留的搜索结果可能会报告覆盖不完整或发生了截断。在不完整的索引里搜不到，并不能证明某次操作从未发生过。

查找直接委派的子聊天请用 `parent:<id>`；查找[聊天地图](/zh-cn/chat-map/)中显示的直接分叉和交接请用 `source:<id>`。查询持久的工作记录请使用独立的[工单筛选器](/zh-cn/tickets/)。
