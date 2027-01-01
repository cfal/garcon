---
title: "Permissions and questions"
description: "Choose an agent permission mode, set Script and CLI rules per executor, and respond to tool requests and structured questions."
---

Provider tool approvals, Garcon Script rules and executor CLI access have separate controls. A provider bypass mode affects provider tools alone. Garcon displays the modes and decisions that the integration supports.

## Choose a mode

Select the permission mode when creating a chat or using its supported configuration controls. Use the live menu as the authority, because an option available for Claude Code may be missing for Amp or Shell.

Planning and read-only modes are useful when investigating unfamiliar code. Editing modes permit a different set of actions. Bypass modes grant broad execution authority.

For Claude Code, **Bypass Permissions** starts Claude in its native bypass mode. **Manual Bypass** starts Claude in its default mode. In both modes, Garcon automatically approves each tool request Claude sends for approval. You still answer `AskUserQuestion` prompts. For Claude’s own tools, neither mode overrides a denial from Claude Code or a Deny rule on the executor. Workflow commands and Shell chats run as the executor’s account and do not follow the agent’s own bans, hooks or sandbox.

From the CLI, discover exact values before selecting one:

```sh
garcon-cli list permissions --agent codex --json
```

Use your selected executor's catalog when working remotely. An accepted permission selection is not an OS-level access restriction.

Garcon applies a supported mode as soon as you choose it, including **Bypass Permissions**. Changing the model, provider or project folder keeps the chat’s saved mode unless you select another one. If you switch agents while a turn is running, the new mode applies with your next message. The current turn and earlier queued messages keep their settings.

## Answer requests

When the agent requests tool approval, inspect the proposed operation in its transcript row. Approve or deny using the offered controls. Structured questions may ask you to select options or enter a response. Plan-exit requests have their own choices, including continuing in the same chat or choosing **Open plan in new chat** to review the plan and pick settings before starting a new chat.

Pending requests are tied to a specific live turn and request identity. Answer only the current request. A resolved row records what happened and offers no approval button. If the executor is reconnecting, wait for readiness rather than trying to approve through another machine.

A provider permission request from a [workflow](/workflows/) agent is answered in that agent's chat. A workflow decision is answered in the run.

CLI automation should retrieve current status and use `permission-decision` or `permission-answer` with the identities it returns. See the [CLI reference](/cli-reference/#wait-and-status) for the exact grammar.

## Script rules

Each executor owns the Script rules for assistants that run there. The rules cover [Garcon Script](/garcon-script/) blocks and legacy agent commands, and one decision covers both. Open **Settings > Server > Executors** and choose **Permissions** beside an executor. Disconnected machines stay editable.

Choose a **Preset** to fill every rule. Editing a rule switches to **Custom**. Missing rules in Custom mean Deny. Even an empty Custom selection lets you read the current chat ID, use private storage, add a row to this chat, list children, watch or read child turns, list agents and models, and read schedules and saved workflows. The `workflows` rule controls creating, changing and deleting saved workflows across the workspace. Starting a run requires `run_child_chats`. Off disables Script.

| Preset | Script behavior within the selected scope |
| --- | --- |
| Off | Deny all actions |
| Read-only | Allow the listed reads, deny mutations |
| Standard | Keep every Read-only grant, allow ordinary collaboration and ask for selected changes |
| Privileged | Ask before answering requests in other chats and allow the other actions |

Each rule is **Allow**, **Ask** or **Deny**. **Allow** normally runs at once. Changing script data still requires approval unless the agent runs its own tools in Bypass Permissions. Direct API chats always need approval for these changes. **Ask** pauses for your decision in the chat. **Deny** is final.

The `snippets` rule controls whether an agent can read and save snippets. Read-only denies both. Standard allows reads and asks before every save. Privileged saves immediately. Before approving, check which chats and schedules use the snippet. Garcon does not keep the old version.

`run_chats` controls starting, resuming and stopping any chat in scope. Read-only denies it, Standard asks and Privileged allows it. The child calls check `run_child_chats` separately. Watching or reading a turn with `watch_turns` or `get_turn` requires `read_chats` even for a direct child.

**Where can Script work** limits which machines the rules reach.

| Scope | Direct operations | Lists and search |
| --- | --- | --- |
| This executor only | Origin executor | Origin executor |
| Direct access to other executors | Known target on any executor | Origin executor |
| All executors with shared search | Any executor | All executors |

The origin is the executor running the chat that made the request. The default, **This executor only**, keeps every operation on the origin. **Direct access to other executors** also allows operations that name a known chat or executor ID on another machine. **All executors with shared search** also allows listing and searching chats across machines. Scope can only narrow a rule. Schedule rules apply to schedules in the current chat at every scope.

The built-in defaults are **Privileged** rules for Local and for a new remote executor. An executor without saved Script rules uses **Privileged**. **Defaults** in the Executors settings holds the rules that new executors receive, for Script and for CLI. Changing it later leaves existing executors unchanged.

An upgrade keeps Script on. Rules saved by an earlier version keep their level. An earlier custom set becomes the preset that matches its rule for starting chats: Allow becomes **Privileged**, Ask becomes **Standard** and Deny becomes **Read-only**. A chat follows its executor if that rule was Allow. After v0.5.1 every remote executor uses **Privileged**. Local and the defaults do too, unless the workspace rule for starting chats was Ask or Deny. The CLI defaults of v0.5.1 reset to Off. Rules that cannot be read are Off.

Saved changes apply to new operations and to running scripts, including in existing sessions. A running script stops at its next step while the change is in place. Script can ask for approval in any turn, including one started by a schedule. Session approvals apply across turns in the same chat.

### Script permissions in a chat

A chat follows its executor's rules until you narrow them for that chat. Open **Script permissions** in the composer controls or in **New Chat** and choose **Use executor settings**, **Off**, **Read-only**, **Standard**, **Privileged** or **Custom**. **Custom** opens a dialog that shows each action beside its current limit.

The result is always the stricter of the executor rules, any launch restriction and your choice, so a chat never gains access. The choice is saved with the chat and applies to new operations and to running scripts. **New Chat** sends it with the first request, so the first turn already follows it. You can change it later or return to **Use executor settings**. A [handoff](/executors/handoffs/) keeps the launch restriction and the chat choice under the new executor's rules.

### Approvals

**Answer permission requests and questions of other chats** is denied in Read-only and Standard.
In Privileged, review the other chat and proposed answer before approving.
Each approval covers one answer. Scripts cannot approve Script cards.

Review the operation and target in the approval card. Choose **Allow once** or, where offered, **Allow for this session**. The session grant covers that operation and target on that chat. It ends when the controller restarts, when the executor's rules or scope change, when the chat's Script permissions change, or when the chat moves to another executor.

To revoke a session approval, open the chat that granted it. While that chat holds approvals, **Session approvals (N)** appears at the bottom of its transcript, above the composer. Open it to see each approved operation and choose **Revoke**.

Provider decisions and CLI commands cannot answer Script approvals. A restriction set when a chat, child or workflow starts can only narrow the executor rules.

### Giving work to a chat with more permissions

Even with **Allow**, Garcon asks before a script gives work to a chat that
would do it with a more permissive mode: the chat's saved mode, or the mode
the script selects when it resumes the chat. For example, a Default chat
needs approval to message, resume or steer a Bypass Permissions chat. Check
the chat, agent, modes and message before approving. Direct API agents have
no tools and count as Default. Session approval applies only while both
chats have the same owner and those modes stay the same. With **Allow** in interactive turns it covers later
messages to the same chats using the same operation. With **Ask** or in automatic turns it covers
only the same message.
**Deny** always blocks the call. Replies to the parent through `reply_parent`
do not trigger this extra question.

## CLI rules

A remote executor's CLI rules decide which `garcon-cli` operations processes under the worker account can run. They are independent of Script rules and choose their own scope. Open them with **CLI rules** in the executor's permissions.

Leave **Off** unless processes on that worker need the CLI. **Read-only** allows chat metadata, transcripts, ticket reads and schedule reads. **Privileged** allows every action except **Workspace maintenance** and turns **Allow executor administration** off. **Admin** allows every action. **Custom** sets each action to **Allow** or **Deny**. The built-in CLI defaults for a new executor are **Off**, with every action denied, and the scope **This executor only**. A Custom choice with every action denied behaves as Off.

| Scope | Direct actions on a known target | Chat lists and searches | Shared schedules |
| --- | --- | --- | --- |
| This executor only | Origin executor | Origin executor | Out of scope |
| Direct access to other executors | Any executor | Origin executor | Out of scope |
| All executors with shared search | Any executor | All executors | Subject to the schedule rules |

The executor running the CLI is the origin, and these rules belong to that worker alone. **This executor only** limits chat operations that target an executor to the worker's own chats. **Direct access to other executors** also allows a known chat or executor on any machine, including Local, while lists and searches stay on the worker. **All executors with shared search** also lists and searches across executors. Each operation still needs its own rule set to **Allow**. Separately granted operations that have no executor target, such as reading and updating tickets, reach workspace-wide data in every scope. Shared schedules apply only with the last scope.

The Local CLI is separate. It uses a private connection to the controller and has no CLI rules of its own. A worker's rules decide what that worker can reach on Local, and the Local CLI plays no part in that.

**Allow executor administration** is a separate switch and defaults off. It lets the worker account change executor configuration, reveal connection secrets and assign provider profiles to other machines. Those machines can then receive provider credentials. It cannot change Script or CLI rules, and it stays inactive while every CLI action is denied.

A worker's rules apply to its whole OS account. Shell commands on that worker can use its grants even when its Script rules are Off. See [CLI grants](/executors/connect/#cli-grants) for the actions and the resume rules.

## Keep boundaries explicit

Garcon is not a sandbox. Native commands, files, terminals and Git operations use the execution account's authority. A project path or file-browser boundary does not contain arbitrary commands. Use appropriate OS accounts, containers and network controls for the work you permit.

A worker with read and messaging rights can forward what it reads. Revoking a rule cannot recall data already sent to a provider or worker.

## Recover a blocked turn

Check whether the turn is waiting for an approval, a question, a Script decision, a ready executor or a manually paused queue. Resolve that condition first. Use Stop for work you no longer want. Closing a tab or signing out does not cancel it. After a lost connection or an unknown outcome, inspect status and native history before repeating the operation.
