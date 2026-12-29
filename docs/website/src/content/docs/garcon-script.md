---
title: "Garcon Script"
description: "Let an assistant call Garcon functions from a chat, try a chat identity request and diagnose blocked operations."
---

Garcon Script lets a live assistant call Garcon functions from a chat. The originating executor includes the Python evaluator. No system Python installation is needed. Each executor's [Script rules](/permissions/#script-rules) decide which requests run, ask first or are refused.

## Try a read-only request

1. Open **Settings > Server > Executors** and choose **Permissions** beside the executor that runs the chat. Local starts with **Privileged** rules. Any preset except Off allows `chat_id()`.
2. Open a saved chat on that executor. When you want guidance tailored to this chat, select the optional `Script: all calls` preamble through **More actions > Configure preambles**. It lists the functions that the current rules allow. The other shipped `Script:` preambles provide focused guidance for Captain, agents, tasks, messages, schedules, tickets, Amp, Manager and workflows.
3. Confirm that the executor is ready.
4. Ask the assistant to return its own chat ID using Garcon Script. Its response should contain a single block like this.

```xml
<garcon-script>
return chat_id()
</garcon-script>
```

The assistant must put the opening and closing tags on separate lines outside Markdown fences. The block must be the last thing in the assistant's response, with no tool call after it. Some providers condense text written before a tool call, and a block inside that text never reaches Garcon. Pasting the example into the composer yourself does not execute it. Keep legacy commands out of the same response. Condensed progress updates never run commands.

## Collect two independent reviews

Open a saved chat in a Git project with a commit to review. Keep the checkout at the same commit for both reviewers. Set `run_child_chats` to **Allow** or approve the starts under **Standard**. Listing children, watching turns and reading their results work whenever Script is on.

Both children start fresh in the parent's project with its agent and provider permission mode. The example adds a Script restriction that turns child scripts off. For enforced read-only access, use a read-only execution environment. The prompts alone cannot prevent writes.

Ask the assistant to run the following block once, wait for both reports, then return one deduplicated list of findings with file locations and any gaps in coverage.

```xml
<garcon-script>
scope = "Inspect HEAD with git show HEAD. Read only. Do not edit files or run tests. "
correctness = start_child_chat(
    scope + "Find correctness regressions. Cite files and lines.",
    title="Correctness review",
    script_permissions="off",
)
coverage = start_child_chat(
    scope + "Find missing test cases. Cite files and expected behavior.",
    title="Coverage review",
    script_permissions="off",
)
turns = [correctness, coverage]
watch = watch_child_turns(turns)
return {"turns": turns, "watch_id": watch["watch_id"]}
</garcon-script>
```

Each start returns a `chat_id` and `turn_id` when Garcon accepts the work. Keep both pairs and the `watch_id`. The watch waits up to an hour and delivers the two results later, in request order, with each child's title and its complete text. When both texts do not fit one result, each gets the same share and keeps a `next_offset`.

For a truncated or missing report, have the assistant call `get_child_turn(turn)` with the saved receipt. Read from byte zero and pass each `next_offset` back as `offset` until it disappears. Check `status` and `incomplete` before merging findings. Flag missing output explicitly. If a receipt is missing, check `list_child_chats()` for the review titles and initial turn IDs before launching anything again.

Use [Workflows](/workflows/) to simulate and repeat a review with an explicit human decision.

## Work with any chat in scope

`start_chat(prompt, **options)` creates an independent chat. Starting, resuming and stopping any chat require `run_chats`, even for a direct child. An independent chat has no parent,
launch record or `ref`. Omit `preambles` to apply the defaults for its project,
agent and tags. Pass `[]` for none. A child gets none by default.

`resume_chat(chat_id, prompt, **options)` starts another turn in an existing
chat. It refuses the calling chat. On an agent change, omitted permission mode and
reasoning effort settings carry over when supported. For each unsupported
setting, the new agent's default applies. The resolved permission mode
cannot exceed the caller's, even when inherited or chosen by default.
Both resume calls return `{chat_id, turn_id, delivery}`. Delivery is
`started` or `steered`. Both calls accept `agent_id`, `provider_id`, `endpoint_id`, `model`,
`reasoning_effort` and `permission_mode`. Omitted settings stay in effect.
Use `allow_steer=True` without settings to steer a running turn. The receiver
sees the sender's chat ID.

Both start calls accept `project_path`, `tags` and `endpoint_id`. Style a start
or resume prompt with `message_title`, `type`, `color` and `collapsible`.
Presentation affects only the transcript. A start or a change of settings
outside the caller's project needs one approval per call. Another executor
counts as another project. Switching agents or raising the permission mode of
a chat with an incomparable agent also needs one approval. Direct API agents
in Default mode can switch among themselves under the normal rule. Only a
caller running tools in bypass mode on the same executor can skip the extra
approval. A mode broader than the caller's is refused.

Use `watch_turns(turns, *, ref?, type?, color?, title?, collapsible?)` and
`get_turn(turn, *, offset?, limit_bytes?)` to read exact turns
in any chat in executor scope. Both require `read_chats`, even for your own
children. They return the same results as the child calls.

`stop_chat(chat_id)` stops only the turn running
when the call began. It refuses the calling chat and all its ancestors.
Waiting messages are paused.

## Start a workflow

Ask the assistant to call `list_saved_workflows()`, then start the chosen ID with `start_child_workflow(workflow=workflow_id, inputs=...)`. It can also supply a complete workflow with `source=`. Review any approval request for commands, locations and permission modes. A chat can start a run independently of its own turn. Use `list_child_workflows()` and `get_child_workflow(run_id)` to follow it, or `stop_child_workflow(run_id)` to stop it.

A workflow sends its starting chat a report when it finishes. It also sends one notice when a failed step, unknown outcome or launch limit stops progress. Questions wait silently. The assistant can read open questions and failed steps with `get_child_workflow`, answer with `answer_child_workflow` and retry an eligible chat or command step twice with `retry_child_workflow`. The run view shows who answered. Review unknown outcomes, raise launch limits and approve bypass or new destinations there.

## Write a block

Use synchronous Python with bounded loops and direct function calls. A leading `chat_id` can be positional. Pass other optional arguments by keyword. Imports, `await` and arbitrary system access are unavailable. When Script is on, an assistant can use `return list_child_chats()` to check existing work before requesting another child.

For reusable functions and role-specific instructions, [import a Python preamble](/preambles/#shipped-preambles). See the [function reference](https://github.com/cfal/garcon/blob/main/docs/garcon-script-reference.md) for signatures and limits.

## Respond to another chat

Use `chat_status(chat_id=target)["pending_requests"]` to inspect pending
agent requests. Check the tool input before using
`answer_permission(target, request_id, "allow")` or denying with `"deny"`.
For questions, use `answer_question(target, request_id, answers)` with
one entry per question containing `question_id` and `option_ids`.
If `free_text` is true, you can send `text` with an empty list of options.
If `notes` is true, you can add `notes` to selected options. Refresh status if the request has changed.

## If a request stalls

Check the executor's [Script rules](/permissions/#script-rules), pending approvals and the executor's bulk connection. A rule set to **Ask** waits for a decision in the chat, and unattended turns cannot answer Ask prompts. A request that names a chat on another machine needs a wider Script scope. A refused block ends with a link to the executor's permissions. An unknown result can mean a change already happened. Check the target chat, ticket or schedule before repeating a write or switching to a legacy command. Validated blocks appear in the chat as **Execute garcon-script** rows paired with bounded outcome summaries. Shared links, exports and CLI reads redact the script source.
