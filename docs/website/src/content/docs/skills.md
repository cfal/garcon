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

Garcon ships scripts for Captain, Amp specialists, independent agents, delegated tasks, messages, schedules, tickets, managed teams and workflows. For work inside a Garcon chat, prefer selecting the matching [prompt or script](/prompts-and-scripts/); it needs no companion skill installation. Use this package for CLI-based workflows and for skills that Garcon does not ship as prompts and scripts yet.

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

Check [script rules and executor CLI permissions](/permissions/) for the operations the skill uses. A remote CLI launcher needs an authorized worker account and a discoverable runtime.

Skills use exact live catalog values and return visible chats, messages or results. They do not grant bypass permissions, synchronize files or guarantee successful work. Inspect each result and the actual diff.

## Skills versus prompts and scripts

[Prompts & scripts](/prompts-and-scripts/) can supply instructions or Python functions for a chat. A skill may also require local files or launchers on the executor.

Check the installed skill against the current [agent command controls](/agent-commands/) before using older XML examples.
