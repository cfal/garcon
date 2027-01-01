---
title: "键盘快捷键"
description: "查询和自定义 Garcon 的工作区、聊天和编辑器快捷键，包括平台特定的修饰键和重叠上下文下的绑定。"
---

打开**设置 > 应用 > 快捷键**可以修改或禁用某项快捷键绑定。快捷键取决于当前处于活动状态的工作区、聊天或文件上下文。给两个操作分配冲突的组合键时，会自动解除原操作的绑定；重置时恢复为当前的默认绑定。

下文的 `Primary` 在 macOS 上指 Cmd，在其他平台上指 Ctrl。明确指定 Ctrl 的绑定在 macOS 上仍然是 Ctrl。浏览器或操作系统的快捷键可能会在 Garcon 收到按键之前拦截某些组合。

## 工作区与聊天 {#workspace-and-chat}

| 操作 | 默认快捷键 |
| --- | --- |
| 命令面板 | Primary+P |
| 侧边栏搜索 | 聊天上下文中为 Primary+S |
| 新建聊天 | Ctrl+N |
| 扩展输入框编辑器 | Ctrl+Shift+E |
| 重命名聊天 | Ctrl+R |
| 删除聊天 | Ctrl+Shift+D |
| 上一个 / 下一个标签页 | Ctrl+Shift+J / Ctrl+Shift+L |
| 上方 / 下方的聊天 | Ctrl+Shift+P / Ctrl+Shift+N |
| 循环切换窗口焦点 | Ctrl+Shift+O |
| 切换窗口全屏 | Ctrl+Shift+F |
| 设置 | Primary+, |
| 向上 / 向下滚动半页 | Ctrl+U / Ctrl+D |
| 复制 / 粘贴 | 未分配 |

## 文件编辑器 {#file-editor}

| 操作 | 默认快捷键 |
| --- | --- |
| 保存 | Primary+S |
| 查找 | Primary+F |
| 替换 | Primary+Alt+F |
| 跳转到指定行 | Primary+Alt+G |
| 跳转到匹配的括号 | Primary+Shift+Backslash |
| 增加 / 减少缩进 | Primary+] / Primary+[ |
| 切换注释 | Primary+/ |
| 向上 / 向下复制行 | Alt+Shift+Up / Alt+Shift+Down |
| 上移 / 下移行 | Alt+Up / Alt+Down |
| 删除当前行 | Primary+Shift+K |
| 上一个 / 下一个文件 | Alt+Left / Alt+Right |

在 macOS 上，文件历史后退/前进的默认键是 Ctrl+- 和 Ctrl+Shift+-。Alt 键在 macOS 上标注为 Option。文件保存和侧边栏搜索可以共用 Primary+S，因为它们生效的上下文不同。

## 安全地自定义 {#customize-safely}

在快捷键设置中选中一项操作，然后按下你想要的组合键进行录制。快捷键必须包含修饰键或功能键；这样普通打字时按键才会正常输入到文本编辑器中。接受更改前，请查看是否有其他绑定被顶掉了。如果某个浏览器自带快捷键对你更有用，可以显式禁用 Garcon 对应的快捷键动作。

这些偏好设置保存在当前浏览器中。另一个浏览器或设备可以使用不同的快捷键。使用设置搜索可以找到界面和键盘相关的控件，而不会改动服务器上的智能体或执行配置。

**复制**和**粘贴**初始未分配。无论如何分配，Cmd+C、Cmd+V、Ctrl+C 和 Ctrl+V 始终可用。复制会复制当前选中的内容，终端中也是如此。粘贴需要 iPad 应用或通过 HTTPS 提供的页面；两者都不可用时，设置中会说明原因。文件编辑器在 Vim 模式下会保留 Ctrl+C 和 Ctrl+V 自用。
