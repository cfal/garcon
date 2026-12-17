---
title: "Garcon Script"
description: "Enable assistant-written Python blocks, try a chat identity request and diagnose blocked operations."
---

Garcon Script lets a live assistant call Garcon functions from a chat. The originating executor includes the Python evaluator. No system Python installation is needed.

## Try a read-only request

1. In **Settings > Server > General**, enable agent commands and open **Script defaults**. Review the rules before applying them. **Apply command rules** permanently replaces the legacy category switches even if scripts remain disabled.
2. Turn on **Enable scripts**. After first enabling scripts, restart the controller to make the optional `Garcon: Script (overlap)` preamble available. Select it explicitly for guidance tailored to this chat.
3. Open **Script permissions** beside the provider shield in a saved chat. Confirm that `chat_id` is allowed and the executor is ready.
4. Ask the assistant to return its own chat ID using Garcon Script. Its response should contain a single block like this.

```xml
<garcon-script>
return chat_id()
</garcon-script>
```

The assistant must put the block at the beginning or end of its message outside Markdown fences. Pasting the example into the composer yourself does not execute it. Keep legacy commands out of the same message.

## Write a block

Use synchronous Python with bounded loops and direct function calls. Pass optional arguments by keyword. Imports, `await` and arbitrary system access are unavailable. With permission to list children, an assistant can use `return list_children()` to check existing work before requesting another child.

For reusable functions and role-specific instructions, [import a Python preamble](/preambles/#built-in-command-preambles). See the [function reference](https://github.com/cfal/garcon/blob/main/docs/garcon-script-reference.md) for signatures and limits.

## If a request stalls

Check [script permissions](/permissions/#script-permissions), pending approvals and the executor's bulk connection. Unattended turns cannot answer Ask prompts. An unknown result can mean a change already happened. Check the target chat, ticket or schedule before repeating a write or switching to a legacy command.
