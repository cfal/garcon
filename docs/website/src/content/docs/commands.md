---
title: "Command surfaces"
description: "Choose the right Garcon command surface: composer slash commands, agent-authored commands, reusable skills or the external CLI."
---

Choose by who initiates the operation and where it runs.

<h2 id="slash">Composer slash commands</h2>

Type `/` in a conversation composer to see built-ins and discovered agent commands. Garcon built-ins include clearing displayed history, forks, handoffs, queue steering, tags and delayed prompts. Available entries depend on chat mode and integration capabilities. See the [slash command reference](/slash-commands/).

<h2 id="composer">Composer input</h2>

Ordinary chat text becomes a prompt or joins the queue when the agent is busy. Attachments and file mentions add context. Text snippets insert editable text; script snippets are attached.

In a saved [Shell or Notes chat](/shell/#literal-input), the composer handles `/rename`, `/move`, `/tag`, `/in`, bare `/fork` and confirmed `/clear`. Leading whitespace bypasses these actions. Shell can still execute the input. **`/in` can schedule an unattended command.** Check [Scheduled prompts](/schedules/#delayed-shell-commands-and-notes) for pending work.

<h2 id="skills">Skills and reusable instructions</h2>

[Garcon Skills](/skills/) teaches agents how to use visible coordination interfaces. [Snippets](/snippets/) add reusable instructions to chat context. Installing a skill does not enable server commands, grant workspace access or start a specialist by itself.

<h2 id="agent-commands">Agent-authored commands</h2>

A live assistant can request [Garcon Script](/garcon-script/) operations such as messaging, child launches and ticket updates. The executor's [Script rules](/permissions/#script-rules) apply to Script blocks and legacy commands alike. See [agent-authored commands](/agent-commands/) for examples.

For a repeatable process involving multiple chats, Shell steps or decisions, [simulate a workflow](/workflows/) before starting a live run.

<h2 id="results">Results and uncertainty</h2>

Creation acceptance is not task completion. Retain the returned chat, turn or request identity, inspect the visible child and wait using the correct protocol. A lost result does not prove the operation failed. Do not blindly launch a second child after a timeout.

<h2 id="cli">External CLI</h2>

Use the [CLI workflows](/cli/) for scripting against a running controller. `--runtime` selects the authenticated origin; `--executor` chooses where new work runs. CLI starts remain ordinary visible chats. The [full reference](/cli-reference/) covers exact selections, reads, writes and wait behavior.
