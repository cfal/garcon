---
title: "Garcon Script"
description: "Enable assistant-written Python blocks, try a chat identity request and diagnose blocked operations."
---

Garcon Script lets a live assistant call Garcon functions from a chat. The originating executor includes the Python evaluator. No system Python installation is needed.

## Try a read-only request

1. In **Settings > Server > Permissions**, turn on **Allow agent commands** and **Allow garcon-script** (confirming **Enable scripts** on first setup) under **Script permissions**, and review the **Workspace default** rules (you can also apply a built-in or custom profile). Enabling scripts, saving workspace defaults or changing Local **Script workspace reads** permanently completes script setup and replaces the legacy agent-command category switches, even if scripts are later turned off.
2. After first enabling scripts, restart the controller to make the optional `Garcon: Script (overlap)` preamble available. Select it explicitly for guidance tailored to this chat.
3. Open **Script permissions** beside the provider shield in a saved chat. Confirm that `chat_id` is allowed and the executor is ready.
4. Ask the assistant to return its own chat ID using Garcon Script. Its response should contain a single block like this.

```xml
<garcon-script>
return chat_id()
</garcon-script>
```

The assistant must put the block at the beginning or end of its message outside Markdown fences. Pasting the example into the composer yourself does not execute it. Keep legacy commands out of the same message.

## Collect two independent reviews

Open a saved chat in a Git project with a commit to review. Keep the checkout at the same commit for both reviewers. In **Script permissions**, set **Start chat** and **Watch and read direct child turns** to **Allow** for this example. The watch rule also covers `get_turn` when the assistant resumes unattended. Allow **List direct children** for recovery.

Both children start fresh in the parent's project with its agent and provider permission mode. The example turns off child scripts. For enforced read-only access, use a read-only execution environment. The prompts alone cannot prevent writes.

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

Each start returns a `chat_id` and `turn_id` when Garcon accepts the work. Keep both pairs and the `watch_id`. The watch waits up to an hour and delivers the two results later, in request order, with up to 480 bytes of text each.

For a truncated or missing report, have the assistant call `get_turn(chat_id, turn_id)` with the saved IDs. Read from byte zero and pass each `next_offset` back as `offset` until it disappears. Check `status` and `best_effort` before merging findings. Flag missing output explicitly. If a receipt is missing, check `list_children()` for the review titles and initial turn IDs before launching anything again.

Use [Workflows](/workflows/) to simulate and repeat a review with an explicit human decision.

## Write a block

Use synchronous Python with bounded loops and direct function calls. Pass optional arguments by keyword. Imports, `await` and arbitrary system access are unavailable. With permission to list children, an assistant can use `return list_children()` to check existing work before requesting another child.

For reusable functions and role-specific instructions, [import a Python preamble](/preambles/#built-in-command-preambles). See the [function reference](https://github.com/cfal/garcon/blob/main/docs/garcon-script-reference.md) for signatures and limits.

## If a request stalls

Check [script permissions](/permissions/#script-permissions), pending approvals and the executor's bulk connection. Unattended turns cannot answer Ask prompts. An unknown result can mean a change already happened. Check the target chat, ticket or schedule before repeating a write or switching to a legacy command. Validated blocks appear in the chat as **Execute garcon-script** rows paired with bounded outcome summaries; shared links, exports and CLI reads redact the script source.
