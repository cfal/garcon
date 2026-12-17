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

Use the provider shield for agent tool permissions and the adjacent Garcon mark for [Script permissions](/permissions/#script-permissions) in a saved chat. Answer permission requests and structured questions inline. Verify the proposed command, directory and scope before approval. Plan-exit choices depend on the agent. A stale or offline request may need a refreshed connection before Garcon can accept a decision.

## Send while work is running

Use the queue for follow-up turns. Use steering only when the integration supports injecting guidance into the current turn. Stop or interrupt deliberately when the current work should not continue. These controls have different effects; see [queues and steering](/queues-and-steering/).

Changing the model, agent, executor or project may require an idle state, a new native session or a handoff. Do not assume a selector change preserves every provider-native behavior. Garcon checks destination capabilities rather than silently substituting a route.

## End and retain work

Read the final answer, inspect the real diff and run relevant checks. An agent's completion message is not evidence that its code passed your project's tests. Rename/tag the outcome, then archive the chat for later search.

Fork to explore another approach, or hand off to a continuation with bounded context. Export or share only the material you intend to disclose. See [history and sharing](/history-and-sharing/).

## Clear and reload

`/clear` and **Clear before message** are available only in Shell and Notes chats. They remove displayed ledger history after confirmation; they do not undo commands that already ran.

AI-agent chats do not offer these actions. Use Reload to read available native history, or fork or hand off to a continuation when supported. Reload is not an exact Undo for Garcon-only or inherited rows, and hiding history is not a way to make a model forget.

After an uncertain result, inspect status and history before resending a mutation. Retrying the same prose can run the operation twice.
