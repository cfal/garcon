---
title: "Garcon Script"
description: "Let an assistant call Garcon functions from a chat, try a chat identity request and diagnose blocked operations."
---

Garcon Script lets a live assistant call Garcon functions from a chat. The originating executor includes the Python evaluator. No system Python installation is needed. Each executor's [Script rules](/permissions/#script-rules) decide which requests run, ask first or are refused.

## Try a read-only request

1. Open **Settings > Server > Executors** and choose **Permissions** beside the executor that runs the chat. Local starts with **Privileged** rules. Confirm that **Get chat ID** is **Allow**.
2. Open a saved chat on that executor. When you want guidance tailored to this chat, select the optional `Garcon: Script (overlap)` preamble. It lists the functions that the current rules allow.
3. Confirm that the executor is ready.
4. Ask the assistant to return its own chat ID using Garcon Script. Its response should contain a single block like this.

```xml
<garcon-script>
return chat_id()
</garcon-script>
```

The assistant must put the opening and closing tags on separate lines outside Markdown fences. The block must be the last thing in the assistant's response, with no tool call after it. Some providers condense text written before a tool call, and a block inside that text never reaches Garcon. Pasting the example into the composer yourself does not execute it. Keep legacy commands out of the same response. Condensed progress updates never run commands.

## Collect two independent reviews

Open a saved chat in a Git project with a commit to review. Keep the checkout at the same commit for both reviewers. In the executor's permissions, set **Start chat** and **Watch and read direct child turns** to **Allow** for this example. **Standard** asks first for both rules, and the watch's later wake-up runs unattended, when Garcon cannot ask. The watch rule also covers `get_turn`. **List direct children** is Allow by default and helps with recovery.

Both children start fresh in the parent's project with its agent and provider permission mode. The example adds a Script restriction that turns child scripts off. For enforced read-only access, use a read-only execution environment. The prompts alone cannot prevent writes.

Ask the assistant to run the following block once, wait for both reports, then return one deduplicated list of findings with file locations and any gaps in coverage.

```xml
<garcon-script>
scope = "Inspect HEAD with git show HEAD. Read only. Do not edit files or run tests. "
correctness = start_chat(
    scope + "Find correctness regressions. Cite files and lines.",
    title="Correctness review",
    script_permissions={"mode": "off"},
)
coverage = start_chat(
    scope + "Find missing test cases. Cite files and expected behavior.",
    title="Coverage review",
    script_permissions={"mode": "off"},
)
turns = [correctness, coverage]
watch = watch_turns(turns)
return {"turns": turns, "watch_id": watch["watch_id"]}
</garcon-script>
```

Each start returns a `chat_id` and `turn_id` when Garcon accepts the work. Keep both pairs and the `watch_id`. The watch waits up to an hour and delivers the two results later, in request order, with each child's title and its complete text. When both texts do not fit one result, each gets the same share and keeps a `next_offset`.

For a truncated or missing report, have the assistant call `get_turn(chat_id, turn_id)` with the saved IDs. Read from byte zero and pass each `next_offset` back as `offset` until it disappears. Check `status` and `best_effort` before merging findings. Flag missing output explicitly. If a receipt is missing, check `list_children()` for the review titles and initial turn IDs before launching anything again.

Use [Workflows](/workflows/) to simulate and repeat a review with an explicit human decision.

## Write a block

Use synchronous Python with bounded loops and direct function calls. Pass optional arguments by keyword. Imports, `await` and arbitrary system access are unavailable. With permission to list children, an assistant can use `return list_children()` to check existing work before requesting another child.

For reusable functions and role-specific instructions, [import a Python preamble](/preambles/#built-in-command-preambles). See the [function reference](https://github.com/cfal/garcon/blob/main/docs/garcon-script-reference.md) for signatures and limits.

## If a request stalls

Check the executor's [Script rules](/permissions/#script-rules), pending approvals and the executor's bulk connection. A rule set to **Ask** waits for a decision in the chat, and unattended turns cannot answer Ask prompts. A request that names a chat on another machine needs a wider Script scope. A refused block ends with a link to the executor's permissions. An unknown result can mean a change already happened. Check the target chat, ticket or schedule before repeating a write or switching to a legacy command. Validated blocks appear in the chat as **Execute garcon-script** rows paired with bounded outcome summaries. Shared links, exports and CLI reads redact the script source.
