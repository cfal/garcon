---
title: "Permissions and questions"
description: "Choose an agent permission mode, understand how Claude Code bypass modes work, and respond to tool requests and structured questions."
---

Provider tool approvals, Garcon Script operations and executor CLI access have separate controls. Garcon displays the modes and decisions that integration supports; there is no universal approval policy shared by every agent.

## Choose a mode

Select the permission mode when creating a chat or using its supported configuration controls. Use the live menu as the authority: an option available for Claude Code may not exist for Amp or Shell.

Planning and read-only workflows are useful when investigating unfamiliar code. Editing modes permit a different set of actions. Bypass modes grant broad execution authority.

For Claude Code, **Bypass Permissions** starts Claude in its native bypass mode. **Manual Bypass** starts Claude in its default mode. In both modes, Garcon automatically approves each tool request Claude sends for approval. You still answer `AskUserQuestion` prompts. Neither mode overrides a denial from Claude Code.

From the CLI, discover exact values before selecting one:

```sh
garcon-cli list permissions --agent codex --json
```

Use your selected executor's catalog when working remotely. An accepted permission selection is not an OS-level access restriction.

## Answer requests

When the agent requests tool approval, inspect the proposed operation in its transcript row. Approve or deny using the offered controls. Structured questions may ask you to select options or enter a response; plan-exit requests have their own choices.

Pending requests are tied to a specific live turn and request identity. Answer only the current request. A resolved row records what happened; it is not another approval button. If the executor is reconnecting, wait for readiness rather than trying to approve through another machine.

CLI automation should retrieve current status and use `permission-decision` or `permission-answer` with the identities it returns. See the [CLI reference](/cli-reference/#wait-and-status) for the exact grammar.

## Script permissions

In a saved chat, open **Script permissions** beside the provider shield. Preview the effective rules and choose **Save** to apply changes.

| Mode | Effect |
| --- | --- |
| Global | Follow workspace defaults |
| Bypass | Allow operations marked Ask while retaining Deny |
| Custom | Override selected rules and inherit the rest |
| Off | Disable ordinary scripts in this chat |

Workspace queries such as transcript search require both the script rule and a workspace read grant on the originating executor. Interactive-only operations such as chat status also require this grant, except adding a row to the current chat.

- **Local** — Open **Settings > Server > General > Script defaults** and enable **Allow workspace reads on Local**.
- **Remote** — Open **Settings > Server > Executors**, choose **CLI permissions** for the worker and enable **Allow workspace reads for scripts on this executor**.

This grant can expose other chats to the worker account and its model provider. It is separate from CLI access.

Review the operation and target in the script approval card. Allow once or, where offered, approve for the session. Revoke temporary grants in **Script permissions**. They expire on controller restart. Provider decisions and CLI commands cannot answer script approvals. Unattended turns cannot ask. See [Garcon Script](/garcon-script/) for setup.

## Keep boundaries explicit

Garcon is not a sandbox. Native commands, files, terminals and Git operations use the execution account's authority. A project path or file-browser boundary does not contain arbitrary commands. Use appropriate OS accounts, containers and network controls for the work you permit.

In **Settings > Server > Executors**, open **CLI permissions** for a remote worker. New workers default to **Off**, which also disables management. **Global** follows **CLI defaults**, initially all denied. **Custom** lets you limit operations and execution scope, initially **This executor only**. Unspecified rules inherit CLI defaults. **Full** grants ordinary operations across executors, including provider approvals. Management requires a separate opt-in.

Shell commands on that worker can use its account's grants even with chat scripts off. Ordinary remote execution needs no CLI grant.

## Recover a blocked turn

Check whether the turn is waiting for an approval, a question, a ready executor or a manually paused queue. Resolve that condition first. Use Stop for work you no longer want; closing a tab or signing out does not cancel it. After a lost connection or an unknown outcome, inspect status and native history before repeating the operation.
