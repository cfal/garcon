---
title: "Command surfaces"
description: "Choose the right Garcon command surface: composer slash commands, agent-authored commands, reusable skills or the external CLI."
---

Garcon has several command surfaces with different callers and authority. Choose the one that matches the workflow rather than treating all slash commands or XML-like text as interchangeable.

<h2 id="slash">Composer slash commands</h2>

Type `/` in a conversation composer to see built-ins and discovered agent commands. Garcon built-ins include context clearing, forks, handoffs, queue steering, tags and delayed prompts. Available entries depend on chat mode and integration capabilities. See the [slash command reference](/slash-commands/).

<h2 id="composer">Composer input</h2>

Ordinary text becomes a prompt, or queued input when the agent is busy. Attachments and file mentions add context. Snippets insert editable text; they do not execute an independent task. Shell and Notes preserve literal input except the explicitly supported clear action.

<h2 id="skills">Skills and reusable instructions</h2>

[Garcon Skills](/skills/) teaches agents how to use visible coordination interfaces. [Preambles](/preambles/) add reusable instructions to chat context. Installing a skill does not enable server commands, grant workspace access or start a specialist by itself.

<h2 id="agent-commands">Agent-authored commands</h2>

An agent can emit recognized commands for messages, delegated work, schedules and tickets when enabled. Placement, caller identity, request correlation and returned envelopes are part of this protocol. Fenced examples and tool output are not executable agent commands. Read [Agent-authored commands](/agent-commands/).

<h2 id="results">Results and uncertainty</h2>

Creation acceptance is not task completion. Retain the returned chat, turn or request identity, inspect the visible child and wait using the correct protocol. A lost result does not prove the operation failed. Do not blindly launch a second child after a timeout.

<h2 id="cli">External CLI</h2>

Use the [CLI workflows](/cli/) for scripting against a running controller. `--runtime` selects the authenticated origin; `--executor` chooses where new work runs. CLI starts remain ordinary visible chats. The [full reference](/cli-reference/) covers exact selections, reads, writes and wait behavior.
