---
title: "Agent-authored commands"
description: "Understand Garcon's in-band agent commands for identity, messages, delegated work, schedules and durable tickets."
---

Use [Garcon Script](/garcon-script/) for new assistant requests. Existing integrations may still emit legacy XML commands. Composer slash commands and the external CLI have separate entry points.

## Placement and controls

Ask the assistant to emit one complete `<garcon-script>` block at a message edge, outside Markdown fences. Keep legacy requests in separate messages. Completing script setup in **Settings > Server > Permissions** replaces legacy category switches permanently, including when Python blocks are disabled. Check [permissions](/permissions/#script-permissions) before troubleshooting an older preamble.

## Identity and messages

Use `chat_id()` to get the current identity. For an existing recipient, use `send_message(recipients, body)`. Verify the destination before disclosing project context. A child can use `reply_parent(body)` to reach its parent.

## Delegated work

Ask for a bounded review with an explicit scope and expected result. With permission, an assistant can request a fresh child like this.

```xml
<garcon-script>
return start_chat("Review the parser diff without editing files.", notify=True)
</garcon-script>
```

Check direct children with `list_children()` before starting another. Use `resume_chat(chat_id, prompt)` for a follow-up and `stop_chat(chat_id)` to stop work while retaining the chat. Copying history requires separate authority and leaves project files in place.

For two independent reviews and one combined report, [watch both child turns](/garcon-script/#collect-two-independent-reviews).

## Schedules and tickets

To create, update or enable [scheduled prompts](/schedules/) through Python, the interactive turn needs both `schedule` and `manage_schedules`. For [tickets](/tickets/), read the record before making a revision-dependent change such as a claim.

## Results and unknown outcomes

Admission is not completion. Match results to the requested child and turn. Available output may be best effort; parent deletion/reload or controller restart can disrupt pending callbacks without undoing child work.

When an outcome is unknown, inspect existing work before issuing a new start. A new request can create a second child. The [CLI](/cli/) exposes exact turn handles when automation needs precise completion tracking.
