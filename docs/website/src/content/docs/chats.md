---
title: "Creating and running chats"
description: "Choose a machine, project, agent and model, attach context and handle approvals while running a Garcon chat."
---

A chat keeps one workstream's instructions, agent settings, tool calls, approvals and results together. Its executor and project directory determine where tool operations happen.

## Compose a useful task

Choose the agent and exact model from the selected executor's catalog. Configure effort and permission mode only where the integration supports them. Specify the intended result, relevant files, constraints and how success should be checked.

Use `@` file mentions to provide project context. File resolution uses the selected machine, not your browser's filesystem. Attach images when the selected route supports them. Review expanded context before sending secrets or large files to a provider.

Preambles supply reusable instructions; snippets insert editable text. Neither should hide the actual task. See [preambles](/preambles/) and [snippets](/snippets/).

## Follow a turn

The transcript retains user messages, assistant output and typed tool activity. Expand a tool call to inspect its arguments and result. Reasoning visibility and tool grouping are presentation preferences, not changes to what the agent executed.

Claude sometimes answers in a progress update: a short, condensed note it writes to you before a tool call. Garcon shows those notes with the assistant's words, apart from verbatim replies, whether or not reasoning is visible. They appear in the sidebar preview, in search, in shares and exports, and in `garcon-cli read`. Because the provider returns them condensed, Garcon never treats one as a command, as the turn's final answer or as a child result.

Use the provider shield for agent tool permissions. The executor's [Script rules](/permissions/#script-rules) decide which assistant requests run, ask first or are refused. To narrow them for one chat, open **Script permissions** in the composer controls or in **New Chat**. The choice only removes access and stays with the chat. See [Script permissions in a chat](/permissions/#script-permissions-in-a-chat). Answer permission requests, structured questions and Script approvals inline. Verify the proposed command, directory and scope before approval. Plan-exit choices depend on the agent. A stale or offline request may need a refreshed connection before Garcon can accept a decision.

## Send while work is running

Use the queue for follow-up turns. Use steering only when the integration supports injecting guidance into the current turn. Stop or interrupt deliberately when the current work should not continue. These controls have different effects; see [queues and steering](/queues-and-steering/).

When you [switch agents in the same chat](/switching-agents/), the new agent starts a fresh session with carried history. If the composer shows a pending switch, your next message applies it. Choose **Cancel agent switch** to keep the current agent.

## End and retain work

Read the final answer, inspect the real diff and run relevant checks. An agent's completion message is not evidence that its code passed your project's tests. Rename/tag the outcome, then archive the chat for later search.

Fork to explore another approach, or hand off to a continuation with bounded context. Export or share only the material you intend to disclose. See [history and sharing](/history-and-sharing/).

## Clear and reload

`/clear` and **Clear before message** are available only in Shell and Notes chats. They remove displayed ledger history after confirmation; they do not undo commands that already ran.

AI-agent chats do not offer these actions. Use Reload to read available native history, or fork or hand off to a continuation when supported. Reload is not an exact Undo for Garcon-only or inherited rows, and hiding history is not a way to make a model forget.

After an uncertain result, inspect status and history before resending a mutation. Retrying the same prose can run the operation twice.
