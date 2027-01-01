---
title: "Slash command reference"
description: "Look up Garcon's built-in slash commands for context, forks, scheduling, renaming, ordering, tags, steering and snippet insertion."
---

Composer slash commands are handled by Garcon or the selected integration. They are distinct from [Garcon Script](/garcon-script/) blocks and from the external CLI.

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
| `/snippet <alias> [arguments]` or `/s <alias> [arguments]` | Expand a saved snippet by alias, or add a script by its exact alias |

The menu is capability- and mode-aware. It also shows discovered agent commands and skills. A matching built-in name takes precedence over discovery; menu presence alone does not prove that every runtime supports its operation.

## Compaction and handoff

Check the selected integration for native compaction support. If unavailable, use a handoff to continue with less context.

Use handoff to prepare a bounded continuation when changing sessions. Neither compaction nor handoff copies project files. Changing the executor from the composer uses the explicit destination workflow in [handoffs](/executors/handoffs/).

## Timing and literal input

`/in` accepts ordered `d`, `h` and `m` units, from one minute through 365 days, and requires an established chat. The scheduling editor handles recurring work and pause/resume controls.

In saved Shell and Notes chats the composer recognizes `/rename <title>`, `/move top|bottom`, `/tag add|rm <tags>`, `/in <duration> <text>`, bare `/fork` and confirmed `/clear`. Start at column zero in lowercase. Separate the name from arguments with ASCII whitespace. Only trailing whitespace is allowed after `/fork` and `/clear`.

Leading whitespace bypasses composer actions. Other forms such as `/fork text`, `/compact` and `/steer` pass through as input. Shell handles `/md ` and `/markdown ` as stdout formatting prefixes. See [Shell input](/shell/#literal-input).

**`/in` saves a one-off input that can run unattended.** In every chat mode, it skips the run if the chat is busy, has pending input or has a paused queue. Review [delayed commands and notes](/schedules/#delayed-shell-commands-and-notes) before scheduling.

For a complete explanation of queue versus steer versus stop, see [live turn control](/queues-and-steering/).
