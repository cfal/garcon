---
title: "Permissions and questions"
description: "Select supported agent permission modes, answer tool approvals and structured questions, and understand what bypass does not guarantee."
---

Permission controls belong to the selected agent integration. Garcon displays the modes and decisions that integration supports; there is no universal approval policy shared by every agent.

## Choose a mode

Select the permission mode when creating a chat or using its supported configuration controls. Use the live menu as the authority: an option available for Claude Code may not exist for Amp or Shell.

Planning and read-only workflows are useful when investigating unfamiliar code. Editing modes permit a different set of actions; bypass modes grant broad execution authority. A bypass selection does not guarantee that a provider will never ask a safety question. Claude Code can still require confirmation for an ambiguous destructive command.

From the CLI, discover exact values before selecting one:

```sh
garcon-cli list permissions --agent codex --json
```

Use your selected executor's catalog when working remotely. An accepted permission selection is not an OS-level access restriction.

## Answer requests

When the agent requests tool approval, inspect the proposed operation in its transcript row. Approve or deny using the offered controls. Structured questions may ask you to select options or enter a response; plan-exit requests have their own choices.

Pending requests are tied to a specific live turn and request identity. Answer only the current request. A resolved row records what happened; it is not another approval button. If the executor is reconnecting, wait for readiness rather than trying to approve through another machine.

CLI automation should retrieve current status and use `permission-decision` or `permission-answer` with the identities it returns. See the [CLI reference](/cli-reference/#wait-and-status) for the exact grammar.

## Keep boundaries explicit

Garcon is not a sandbox. Native commands, files, terminals and Git operations use the execution account's authority. A project path or file-browser boundary does not contain arbitrary commands. Use appropriate OS accounts, containers and network controls for the work you permit.

The remote **Allow workspace CLI access** grant can also authorize permission decisions, including bypass execution, across the workspace. It is not limited to that worker's chats. Do not enable it just to make ordinary remote agent execution work.

## Recover a blocked turn

Check whether the turn is waiting for an approval, a question, a ready executor or a manually paused queue. Resolve that condition first. Use Stop for work you no longer want; closing a tab or signing out does not cancel it. After a lost connection or an unknown outcome, inspect status and native history before repeating the operation.
