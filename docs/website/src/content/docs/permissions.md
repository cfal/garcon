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

Before a browser agent switch, queued switch, endpoint change, project move or turn submission widens the permission mode (such as leaving **Plan Mode**, moving into **Accept Edits**, **Manual Bypass** or **Bypass Permissions**, or escalating from **Manual Bypass** to **Bypass Permissions**) or carries either bypass mode to a changed destination (agent, provider or endpoint, protocol, executor or project folder)—unless you already explicitly picked that mode for the exact target—Garcon opens **Review permissions** comparing **Current settings** and **Proposed settings**. Supported safer modes appear as **Use &lt;mode&gt; instead** alongside **Continue with &lt;agent&gt; using &lt;mode&gt;**.

## Answer requests

When the agent requests tool approval, inspect the proposed operation in its transcript row. Approve or deny using the offered controls. Structured questions may ask you to select options or enter a response; plan-exit requests have their own choices, including continuing in the same chat or choosing **Open plan in new chat** to review the plan and pick settings before starting a new chat.

Pending requests are tied to a specific live turn and request identity. Answer only the current request. A resolved row records what happened; it is not another approval button. If the executor is reconnecting, wait for readiness rather than trying to approve through another machine.

CLI automation should retrieve current status and use `permission-decision` or `permission-answer` with the identities it returns. See the [CLI reference](/cli-reference/#wait-and-status) for the exact grammar.

## Script permissions

In a saved chat, open **Script permissions** beside the provider shield. Preview the effective rules—or select a built-in or custom profile to preview its changes and choose **Apply profile** (confirming widening when prompted) to stage a **Custom** copy—then choose **Save** to apply changes. Manage profiles and the **Workspace default** in **Settings > Server > Permissions**.

| Mode | Effect |
| --- | --- |
| Global (**Follow workspace**) | Follow workspace defaults |
| Bypass (**Auto-allow Ask (Advanced)**) | Allow operations marked Ask while retaining Deny |
| Custom | Override selected rules and inherit the rest |
| Off | Disable ordinary scripts in this chat |

Workspace queries such as transcript search require both the script rule and a workspace read grant on the originating executor. Interactive-only operations such as chat status also require this grant, except adding a row to the current chat.

Open **Settings > Server > Permissions** (or follow an executor's **Permissions** link from **Settings > Server > Executors**) and enable **Script workspace reads** under **Executor permissions**. On **Local**, choose **Confirm and apply**; on an unconfigured workspace, changing Local workspace reads also permanently completes script setup and replaces the legacy agent-command category switches even when scripts stay off. On a remote worker row, choose **Save &lt;executor&gt;**, then confirm with **Save and widen access**.

This grant can expose other chats to the worker account and its model provider. It is separate from CLI access.

Review the operation and target in the script approval card. Allow once or, where offered, approve for the session. Revoke temporary grants in **Script permissions**. They expire on controller restart. Provider decisions and CLI commands cannot answer script approvals. Unattended turns cannot ask. See [Garcon Script](/garcon-script/) for setup.

## Keep boundaries explicit

Garcon is not a sandbox. Native commands, files, terminals and Git operations use the execution account's authority. A project path or file-browser boundary does not contain arbitrary commands. Use appropriate OS accounts, containers and network controls for the work you permit.

In **Settings > Server > Permissions**, expand a remote worker under **Executor permissions** (or follow its **Permissions** link from **Settings > Server > Executors**). New workers default to **Off**, which also disables management. **Global** follows **Remote CLI defaults**, initially all denied and scoped to **This executor only**. **Custom** lets you limit operations and execution scope, initially **This executor only**; rules set to **Global** inherit **Remote CLI defaults**. **Full** grants ordinary operations across executors, including provider approvals. Management requires a separate opt-in.

Shell commands on that worker can use its account's grants even with chat scripts off. Ordinary remote execution needs no CLI grant.

## Recover a blocked turn

Check whether the turn is waiting for an approval, a question, a ready executor or a manually paused queue. Resolve that condition first. Use Stop for work you no longer want; closing a tab or signing out does not cancel it. After a lost connection or an unknown outcome, inspect status and native history before repeating the operation.
