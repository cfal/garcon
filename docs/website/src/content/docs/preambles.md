---
title: "Preambles"
description: "Apply reusable instructions by project, executor, agent or tag, and choose Garcon's built-in Script preambles."
---

Preambles are reusable instructions applied at conversation boundaries. Use them for project conventions, review criteria or controller command protocols rather than pasting the same setup into every task.

## Create and scope

Open **Preambles** from the sidebar's More actions menu. Choose **New > Markdown** for text or **New > Python** for a script. Enter a title and write the instructions in **Editor**. In **Settings**, choose the scope and turn on automatic use in new chats to see the agent and tag filters. Path rules include an executor, because the same directory name on different machines is not the same project.

Agent and tag filters narrow automatic defaults. Manual selections still respect project and executor scope. Include nested directories only when the rule should cover them. Reorder entries when instruction order matters. Keep each preamble focused so readers can understand its effect before selecting it.

## Select instructions

New chats resolve eligible defaults from their executor, project, agent and tags. To choose instead, open the preamble picker in **New Chat**, add entries in the order you want and choose **Apply**. For an existing chat, choose **More actions > Configure preambles**, edit the ordered selection and save. The change applies to the next message, including one sent with Ctrl+Enter. Missing or out-of-scope entries remain visible as unavailable rather than silently becoming another preamble.

Type `/s <alias>` to add a script by its exact alias, in any case (`/s AMP` finds `amp`). `/s` never matches a title or `garcon-` prefix. If no script or snippet has that exact alias, the snippet picker opens with the typed text as its search. Add more scripts in the order you want. Sending, queuing or steering the message adds them to the chat. Remove an active preamble under **This chat** to change the selection immediately.

Application boundaries include a new chat, fork, continuation, agent switch and explicit selection change. Preambles are not blindly prepended to every message, and editing a preamble does not rewrite historical transcript rows.

CLI starts accept repeated `--preamble <uuid>` selections or `--no-preamble`. Omission uses defaults. CLI parentage does not inherit the parent's preamble selection.

## Shipped preambles

Garcon installs focused Python preambles with the server. They are switched off by default, so select one explicitly for a chat or enable it as an automatic default:

| Preamble | Alias | Purpose |
| --- | --- | --- |
| `Script: all calls` | — | Show the calls allowed for this chat and its current Script rules. This entry is always manual-only. |
| `Script: garcon-captain` | `captain` | Search, inspect, organize and coordinate chats. |
| `Script: garcon-agent` | `agent` | Start, resume and monitor independent chats. |
| `Script: garcon-task` | `task` | Delegate and monitor direct child chats. |
| `Script: garcon-message` | `message` | Send messages between chats. |
| `Script: garcon-schedule` | `schedule` | Schedule prompts for the current chat. |
| `Script: garcon-ticket` | `ticket` | Query and change durable tickets. |
| `Script: garcon-amp` | `amp` | Consult Oracle, Finder, Librarian and Reporter in separate child chats. |
| `Script: garcon-manager` | `manager` | Lead a team of persistent child chats with labels and profiles. |
| `Script: garcon-workflow` | `workflow` | Write, save and start workflows, handle questions and review results. |

Shipped entries have a **Built in** mark and follow the installed Garcon version. A script's alias is an optional setting like on/off and scope: changing or clearing it keeps **Built in** and survives restarts and updates. An empty field means the script has no name. Aliases must be unique across snippets and preambles, including switched-off or broken ones; a conflicting name you choose is refused with the owner named. If a shipped name is already taken by your snippet or preamble, that script gets no name and is found by its title. Changing a script's title or Python source makes it your own copy under the same ID. Use **Restore built-in preambles** at the bottom of the list to restore deleted entries or replace the edited title and source while keeping aliases. Deleted entries return switched off with their shipped scope. Edited entries keep their other settings. Restoring never changes a chat's saved selection, so a deleted ID becomes usable again when restored.

XML commands and Python calls use the same [Script rules](/permissions/#script-rules).

To share your own functions, choose **New > Import .py**. Garcon checks the script as you edit. Review the source and open **Preview groups** to see each role’s instructions and callable functions before saving. Select the intended group for each chat. A group grants no permissions. See the [Python preamble guide](https://github.com/cfal/garcon/blob/main/docs/garcon-script-preambles.md).

## Variables and limits

Runtime variables include `{{chat_id}}`, `{{current_date}}` and `{{current_date_local}}`. Dates use `YYYY-MM-DD`; local date means the controller's timezone. Queued input keeps its input timestamp rather than being rewritten when it eventually runs.

A preamble is limited to 32,000 characters and a combined application to 64,000. Avoid secrets in globally applicable instructions. An optional alias lets you insert a text preamble as editable text or choose a script by its exact alias; see [snippets](/snippets/).
