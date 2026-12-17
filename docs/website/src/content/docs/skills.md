---
title: "Garcon Skills"
description: "Install the companion skill pack and choose workflows for coordination, messages, delegation, schedules, tickets and specialist review."
---

Garcon Skills is the optional companion package that teaches compatible agents to use Garcon's visible control interfaces. It is separate from the Garcon application and does not create new worker permissions.

## Install

On the account/machine where the agent loads its skills:

```sh
git clone https://github.com/cfal/garcon-skills.git
cd garcon-skills
./link.sh
```

The installer links skills into `~/.claude/skills`, `~/.codex/skills`, `~/.agents/skills` and `~/.pi/agent/skills`. It replaces existing entries with the same names, including non-symlink entries. Back up local customizations first. Keep the checkout available because the installed entries are links.

Run `./unlink.sh` from the checkout to remove only symlinks pointing back to it. Installing on the controller does not install skills on remote executors; repeat setup where agents actually run.

## Choose a workflow

| Skill | Purpose |
| --- | --- |
| `garcon-captain` | Search, inspect, organize and coordinate visible chats |
| `garcon-agent` | Start or resume a selected Pi, Claude, Codex or OpenCode agent through the CLI |
| `garcon-task` | Manage direct delegated child chats using in-chat commands |
| `garcon-message` | Send messages to existing chats, with visible provenance unless explicitly anonymous |
| `garcon-schedule` | Schedule a future or recurring prompt in the current chat |
| `garcon-ticket` | Read, create, claim, update and close durable tickets |
| `garcon-amp` | Equip a parent with fresh Oracle, Finder, Librarian and Reporter specialists |

Request a bounded workflow: "Use Garcon to ask for an independent review of this diff" is more useful than a vague instruction to spawn helpers. Specify directory, desired result, editing constraints and validation expectations.

## Requirements and authority

The server must be running and the applicable agent-command gates enabled under **Settings > Server > General**. CLI-based skills need a discoverable runtime; on a remote worker they also need **Allow workspace CLI access**. That grant is workspace-wide, not limited to the worker's own chats.

Skills use exact live catalog values and return visible chats, messages or results. They do not grant bypass permissions, synchronize files or guarantee successful work. Inspect each result and the actual diff.

## Skills versus preambles

The six built-in command preambles provide selected protocol instructions without installing the companion repository. Skills contain more complete workflows and specialist orchestration. A preamble's presence is not evidence that a CLI launcher exists, and a skill's presence is not evidence that a required server grant is enabled.

Keep the companion repository current with the controller's supported contracts. Where the raw protocol allows omitted route attributes, a skill may deliberately require explicit agent/model selection. Follow the skill for skill-driven work; see [agent commands](/agent-commands/) for protocol behavior.
