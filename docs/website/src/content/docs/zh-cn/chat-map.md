---
title: "聊天地图"
description: "在聊天地图中追踪分叉和交接关系，并通过侧边栏筛选器找到委派的子聊天。"
---

聊天地图展示各个对话之间的关联。它回答“这项工作是从哪里来的？”这个问题，而不需要你凭一串标签页或时间戳去回忆拼凑。

[![发布审查聊天中的智能体报告和聊天地图，旁边的侧边栏显示嵌套聊天](../../../../../../screenshots/readme-agent-coordination-dark.png)](/screenshots/readme-agent-coordination-dark.png)

## 打开与浏览 {#open-and-navigate}

从工作区窗口的添加菜单打开**聊天地图**。搜索一个聊天，展开它的后代，选中某一项即可打开对话。在大工作区里，可以用展开/折叠控件把注意力集中到一条工作线上。

每条连线都沿着一次分叉或交接，回溯到记录的来源聊天。如果只想找从一个聊天直接分叉或交接出来的聊天，请在[侧边栏搜索](/zh-cn/search/)中使用 `source:<chat-id>`。

## 形成有意义的派生关系 {#create-meaningful-lineage}

分叉聊天可以探索另一种方案，交接则带着整理好的上下文继续工作。这两种操作都会在聊天地图中创建一条连线，但默认都不会指定委派父聊天。

对于委派工作，请使用侧边栏嵌套或 `parent:<chat-id>` 筛选器。带 `--parent` 的 CLI 启动，或通过 [Garcon Script](/zh-cn/agent-commands/#delegated-work) 的 `start_child_chat` 新建子聊天，会指定父聊天，但不会创建地图连线。用 `set-parent` 更改父聊天也不会改变聊天地图。

在脚本中通过 `start_child_chat(..., copy_history=True)` 启动子聊天时，会同时记录两种关系。侧边栏显示委派父聊天，而聊天地图显示一条来自被复制历史记录的那个聊天的分叉连线。

## 来源缺失或已归档 {#missing-or-archived-context}

草稿不会出现在聊天地图中。如果记录的来源不可用，地图会在对应位置显示一个缺失来源占位。可以尝试用[搜索](/zh-cn/search/)查找已归档的对话。已删除的来源无法重新打开。

想画出自己的关联线而不改变分叉或交接历史，请使用[画布](/zh-cn/canvases/)。
