---
title: "Forks and handoffs"
description: "Continue or fork a conversation and explicitly change its executor without assuming project files or native sessions are copied."
---

To continue in the same checkout with a different agent, [switch agents in the composer](/switching-agents/). Use the executor selector to move work to another machine or `/handoff` to continue in a new chat.

## Move a chat to another executor

1. Finish or stop the current turn. Resolve queued inputs and paused work before moving.
2. Use the executor selector beside the composer's model selector.
3. Choose the destination directory on the target machine. Browse its folders or select a pinned path or worktree.
4. Keep the existing agent/model if supported there, or choose an explicit replacement.
5. Confirm **Use This Executor** after the destination folder validates.

Selection opens a configuration dialog and does not move the chat immediately. Cancel keeps the original configuration. Confirmation performs a promptless handoff without sending or consuming the draft in your composer. If moving to the target widens the permission mode or enters or retains **Manual Bypass** or **Bypass Permissions** without an explicit mode choice for that target, Garcon asks you to **Review permissions** before moving the chat. It offers supported safer modes beside continuing in the proposed mode.

Changing only the model leaves the executor and folder in place. For an executor change, the destination gets a fresh native execution context with carried transcript context. Garcon does not copy files, Git changes, environment variables or native login state. Push/clone or otherwise synchronize the checkout yourself before moving.

A handoff to another executor discards pending [Script](/garcon-script/) approvals and session grants, and applies the destination executor's live [Script rules](/permissions/#script-rules). The chat's saved launch restriction and its [Script permissions](/permissions/#script-permissions-in-a-chat) stay with it under those rules. The active turn keeps its own Script restriction until it finishes. Garcon refuses to move an active workflow turn that cannot be moved safely until it finishes.

## Continue in a new chat

Use `/handoff` with a continuation prompt when you want a new chat with compacted context rather than a longer native session. It is distinct from changing an existing chat's executor. Handoffs require an idle chat and appropriate context preparation; inspect the resulting continuation before asking it to mutate files.

## Fork instead

Fork when both lines of investigation should remain available. Integration capabilities determine whether native forking, forking at a selected message or forking during a running turn is available. Forking is not a repository snapshot. Use separate Git worktrees for concurrent editing. Browser and CLI forks inherit the source chat's saved settings and permission mode, and prompted browser forks verify the displayed source settings have not changed before starting. When the agent has not written the fork point to native history yet, **Fork without native history?** (**Continue in a fresh session if needed**) asks about session history separately without changing permissions.

In Garcon Script, `start_chat("Review the changes", copy_history=True)` starts a delegated child with the parent’s conversation through the request that starts it. This requires the `copy_history` permission and records a fork in Chat Map. Later messages stay in their respective chats.

## Failure and recovery

If the destination is offline or its folder/model is invalid, correct that target rather than substituting Local. After an interrupted handoff, inspect the chat's saved executor, project and transcript before sending again. A lost response does not prove ownership stayed on the source.

Shell chats can hand off to AI agents with command history. Handoffs into Shell, including executor transfers, are rejected; start a new Shell chat instead.
