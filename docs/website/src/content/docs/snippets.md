---
title: "Snippets"
description: "Insert reusable text snippets, run Python script snippets, and choose what new chats receive automatically."
---

Use one library for text snippets you want to paste and Python script snippets you want an agent to run. Open **More actions > Snippets**. Search everything together or filter by **All**, **Built-in**, **Text**, **Scripts**, or **Automatic**.

## Create an entry {#create-an-entry}

Choose **New > Text snippet** or **New > Script snippet**. Give the entry a title and write its text or Python source. **Import** reads a `.py`, `.md`, or `.txt` file. **Export** downloads the entry. Review imported code before saving it.

An **Alias** is optional. It is the short name used with `/s`, `;;`, and the scissors button. Aliases are unique across the whole library. An entry without an alias can always be found by its title. If you clear a built-in script snippet's alias, it stays empty after restarts and updates.

Click a row or **... > Edit** to edit it, and choose **Delete** to remove it from the library. Deleting a built-in entry or changing its title or Python source can be reversed with **Restore built-in snippets**. Changing an alias does not stop built-in updates.

## Insert by hand {#insert-by-hand}

Type `/s alias` in any case, or open **Add to message** with `;;` or the scissors button. The alias must match exactly; titles and prefixes are not guessed. If no alias matches, the picker opens with your text as its search. Search also finds titles and descriptions.

A text snippet becomes editable text in your draft. Review the expanded text before sending it. A script snippet appears above the draft and joins the chat's selection when you send the message. Entries without aliases are offered by title. Script snippets are not offered in scheduled prompts or Shell, where **Add a snippet** inserts a text snippet only.

`{{arguments}}` is filled with your input or the saved default. Any words after an alias are kept.

## Use snippets automatically {#use-snippets-automatically}

Turn on **Automatic in new chats** in an entry's settings. Choose where it applies: all projects or selected folders and executors, plus optional agent and tag filters. These settings affect only automatic use, never insertion by hand.

New chats receive automatic snippets in library order. Open **Automatic snippets** to review or change a running chat's selection. Changes take effect with the next message, including queued and steered input. The transcript marks delivery as **Sent to the agent**; earlier rows are not rewritten. Remove a snippet from a chat to stop future delivery without deleting it from the library.

Click a column title to sort the list: each click switches direction and a third click returns to library order. Sorting only changes the view and never the saved order for new chats; manual Move actions are unavailable while sorted. **Last modified** shows relative dates such as "5 days ago".

## Text variables {#text-variables}

| Variable | Meaning |
| --- | --- |
| `{{arguments}}` | Your arguments or the saved default |
| `{{project_path}}` | The destination chat's project path |
| `{{chat_id}}` | The destination chat ID |
| `{{current_date}}` | UTC date, `YYYY-MM-DD` |
| `{{current_date_local}}` | Controller-local date, `YYYY-MM-DD` |

Insertion expands text once. Variable-looking text inside argument values stays literal. `{{current_time}}` is not supported. A scheduled prompt expands at insertion time and saves the result, not a live reference; chat ID and date variables remain active until each dispatch. Change the `;;` shortcut in **Settings > App > Behavior** if it conflicts with your normal text.

## Python script snippets {#python-script-snippets}

A script snippet can expose different groups of instructions and functions. Use **Groups** to inspect them before saving, then choose the intended group for each chat. Groups do not grant permissions by themselves. See the [Python script guide](https://github.com/cfal/garcon/blob/main/docs/garcon-script-preambles.md) and [Script rules](/permissions/#script-rules).

Garcon ships these script snippets, switched off by default:

| Script snippet | Alias | Purpose |
| --- | --- | --- |
| `All calls` | — | Show the calls allowed for this chat and its current Script rules. Always manual-only. |
| `garcon-captain` | `captain` | Search, inspect, organize, and coordinate chats. |
| `garcon-agent` | `agent` | Start, resume, and monitor independent chats. |
| `garcon-task` | `task` | Delegate and monitor direct child chats. |
| `garcon-message` | `message` | Send messages between chats. |
| `garcon-schedule` | `schedule` | Schedule prompts for the current chat. |
| `garcon-ticket` | `ticket` | Query and change durable tickets. |
| `garcon-amp` | `amp` | Consult Oracle, Finder, Librarian, and Reporter in separate child chats. |
| `garcon-manager` | `manager` | Lead a team of persistent child chats. |
| `garcon-workflow` | `workflow` | Write, save, and start workflows. |
| `garcon-snippets` | `snippets` | Write, check and save snippets. |

Built-in entries follow the installed version. A shipped alias appears only if another entry does not already use it; otherwise the entry has no alias and is found by title. Garcon never renames a user entry to resolve a conflict.

## Limits and safety {#limits-and-safety}

Text and arguments are each limited to 32,000 characters; combined automatic text is limited to 64,000. The library holds 200 entries, including at most 100 automatic entries. A chat can receive at most 100 entries. Text containing the reserved file-context separator can be pasted but cannot be automatic or given to a chat.

Review Python code and avoid secrets in shared text. Insertion and automatic text are not shell-aware escaping or safety checks.
