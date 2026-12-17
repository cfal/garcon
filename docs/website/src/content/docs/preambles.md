---
title: "Preambles"
description: "Apply reusable instructions by project, executor, agent or tag, and manage Garcon's editable built-in command preambles."
---

Preambles are reusable instructions applied at conversation boundaries. Use them for project conventions, review criteria or controller command protocols rather than pasting the same setup into every task.

## Create and scope

Open **Preambles** from the sidebar's More actions menu. Give an entry a descriptive title and instruction text. Set it globally or restrict it to project paths. Path rules include an executor, because the same directory name on different machines is not the same project.

Use agent and tag filters to narrow eligibility. Include nested directories only when the rule should cover them. Reorder entries when instruction order matters. Keep each preamble focused so readers can understand its effect before selecting it.

## Select instructions

New chats resolve eligible defaults from their executor, project, agent and tags. You can choose an explicit ordered selection instead. Missing or out-of-scope entries remain visible as unavailable rather than silently becoming another preamble.

Application boundaries include a new chat, fork, continuation, agent switch and explicit selection change. Preambles are not blindly prepended to every message, and editing a preamble does not rewrite historical transcript rows.

CLI starts accept repeated `--preamble <uuid>` selections or `--no-preamble`. Omission uses defaults. CLI parentage does not inherit the parent's preamble selection; an in-chat delegated child starts with no preambles under its own command contract.

## Built-in command preambles

Garcon supplies six editable entries: Captain control room, chat identity, inter-chat messages, delegated agents, scheduled prompts and tickets. They are excluded from automatic defaults and can be selected per chat.

Fresh workspaces receive all six. Existing workspaces receive missing entries without overwriting edits or restoring intentionally deleted ones. [Garcon Skills](/skills/) provides deeper workflows; a preamble is not a replacement for the skill's complete usage contract.

## Variables and limits

Runtime variables include `{{chat_id}}`, `{{current_date}}` and `{{current_date_local}}`. Dates use `YYYY-MM-DD`; local date means the controller's timezone. Queued input keeps its input timestamp rather than being rewritten when it eventually runs.

A preamble is limited to 32,000 characters and a combined application to 64,000. Avoid secrets in globally applicable instructions. An optional snippet short name lets you insert a preamble as editable text; see [snippets](/snippets/).
