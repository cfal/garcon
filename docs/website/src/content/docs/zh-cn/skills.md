---
title: "Garcon Skills"
description: "安装配套技能包，并为协调、消息、委派、定时计划、工单和专家审查选择合适的工作流。"
---

Garcon Skills 是可选的配套包，用来教兼容的智能体如何使用 Garcon 可见的控制接口。它独立于 Garcon 应用本身，不会授予任何新的工作进程权限。

## 安装 {#install}

在智能体加载技能的账号和机器上执行：

```sh
git clone https://github.com/cfal/garcon-skills.git
cd garcon-skills
./link.sh
```

安装脚本会把技能链接到 `~/.claude/skills`、`~/.codex/skills`、`~/.agents/skills` 和 `~/.pi/agent/skills`。它会替换同名的现有条目，包括非符号链接的条目。请先备份本地的自定义修改。请保留这份检出目录，因为安装后的条目都是指向它的链接。

从检出目录运行 `./unlink.sh` 只会移除指回该检出目录的符号链接。在控制器上安装技能不会把技能装到远程执行器上；请在智能体实际运行的机器上重复安装步骤。

Garcon 内置了面向 Captain、Amp 专家、独立智能体、委派任务、消息、定时计划、工单、由管理智能体带领的团队和工作流的脚本。如果是在 Garcon 聊天内部使用，请优先选择对应的[提示词和脚本](/zh-cn/prompts-and-scripts/)；它不需要安装配套技能包。对于基于 CLI 的工作流，以及 Garcon 尚未做成提示词和脚本的技能，请使用这个技能包。

## 选择工作流 {#choose-a-workflow}

| 技能 | 用途 |
| --- | --- |
| `garcon-captain` | 搜索、检查、整理和协调可见的聊天 |
| `garcon-agent` | 通过 CLI 启动或恢复所选的 Pi、Claude、Codex 或 OpenCode 智能体 |
| `garcon-task` | 使用聊天内命令管理直接委派的子聊天 |
| `garcon-message` | 向现有聊天发送消息；除非显式要求匿名，否则来源对对方可见 |
| `garcon-schedule` | 在当前聊天中安排未来一次或周期性的定时提示 |
| `garcon-ticket` | 读取、创建、认领、更新和关闭持久工单 |
| `garcon-amp` | 为父智能体配备全新的 Oracle、Finder、Librarian 和 Reporter 专家 |

请提出有明确边界的工作流需求：例如“用 Garcon 请另一个智能体独立审查一下这份差异”，比含糊地让它“叫几个帮手来看看”更有用。请说清楚目录、期望的结果、修改限制和验证要求。

## 要求与权限 {#requirements-and-authority}

请为技能要用到的操作检查 [Garcon Script 规则和执行器 CLI 权限](/zh-cn/permissions/)。远程 CLI 启动器需要一个已授权的工作进程账号和一个能被自动发现的运行环境。

技能使用实时目录中的确切取值，并返回可见的聊天、消息或结果。它们不会授予跳过权限检查的权限，不会同步文件，也不能保证工作一定成功。请检查每一项返回的结果和实际的代码差异。

## 技能与提示词和脚本的区别 {#skills-versus-prompts-and-scripts}

[提示词和脚本](/zh-cn/prompts-and-scripts/)可以为聊天提供指令文本或 Python 函数。而技能可能还要求执行器上存在本地文件或启动脚本。

在使用较旧的 XML 命令示例之前，请先对照当前版本的[智能体命令控件](/zh-cn/agent-commands/)检查已安装的技能是否匹配。
