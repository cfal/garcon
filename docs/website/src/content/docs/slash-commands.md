---
title: "Slash command reference"
description: "Look up Garcon's built-in slash commands for context, forks, scheduling, renaming, ordering, tags, steering and snippet insertion."
---

Composer slash commands are handled by Garcon or the selected integration. They are distinct from assistant-emitted XML commands and from the external CLI.

## Built-in reference

| Command | Effect |
| --- | --- |
| `/clear` | Shell and Notes only: confirm removal of displayed ledger history without undoing executed commands |
| `/compact [instructions]` | Request native compaction where supported |
| `/fork` | Fork the conversation using the integration's available capability |
| `/handoff <prompt>` | Continue in a new chat with prepared, compacted context |
| `/in <duration> <prompt>` | Schedule a prompt in the current established chat |
| `/rename <title>` | Rename this chat |
| `/move top` or `/move bottom` | Reposition within its section in Manual order |
| `/tag add <tag>...` or `/tag rm <tag>...` | Add or remove one or more space-separated chat tags |
| `/steer <guidance>` | Guide the active turn where supported |
| `/st <guidance>` | Alias for `/steer` |
| `/snippet <short-name> [arguments]` or `/s <short-name> [arguments]` | Expand a named saved snippet into the composer |

The menu is capability- and mode-aware. It also shows discovered agent commands and skills. A matching built-in name takes precedence over discovery; menu presence alone does not prove that every runtime supports its operation.

## Compaction and handoff

Garcon-driven native compaction is available on Codex and OpenCode. Other routes reject it with guidance to use handoff. Claude's own automatic context management is separate from Garcon exposing a native compaction action.

Use handoff to prepare a bounded continuation when changing sessions. Neither compaction nor handoff copies project files. Changing the executor from the composer uses the explicit destination workflow in [handoffs](/executors/handoffs/).

## Timing and literal input

`/in` accepts ordered `d`, `h` and `m` units, from one minute through 365 days, and requires an established chat. The scheduling editor handles recurring work and pause/resume controls.

Shell and Notes treat slash-like text literally except the confirmed standalone lowercase `/clear`. `/md ` and `/markdown ` are Shell-specific stdout-rendering prefixes. Do not paste an AI-chat command into Shell expecting the same behavior.

For a complete explanation of queue versus steer versus stop, see [live turn control](/queues-and-steering/).
