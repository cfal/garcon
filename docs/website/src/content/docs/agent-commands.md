---
title: "Agent-authored commands"
description: "Understand Garcon's in-band agent requests for identity, messages, delegated work, schedules and durable tickets."
---

Use [Garcon Script](/garcon-script/) for new assistant requests. Select the appropriate built-in script through **More actions > Automatic snippets**, or `All calls` for guidance tailored to the chat's current rules. Existing integrations may still emit legacy XML commands. Composer slash commands and the external CLI have separate entry points.

## Placement and controls

Ask the assistant to emit one complete `<garcon-script>` block on its own lines outside Markdown fences. The block must be the last thing in the assistant's response, with no tool call after it. Some providers condense text written before a tool call, and a block inside that text never reaches Garcon. Keep legacy requests in separate messages, also at the end of the assistant's response with no tool calls after them. Condensed progress updates never run commands. Legacy commands and Script operations share the executor's [Script rules](/permissions/#script-rules). Both `chat_id()` and `garcon-get-chat-id` work whenever Script is on. Check those rules before troubleshooting an older text or script snippet.

## Identity and messages

Use `chat_id()` to get the current identity. For an existing recipient, use `send_message(recipients, body)`. Verify the destination before disclosing project context. A child can use `reply_parent(body)` to reach its parent.

The receiving agent reads each message, reply or resumed prompt in a separate `<garcon-message>` envelope. It includes the sender’s ID and saved chat title when available. On replies, `hide_chat_id=True` and `hide_name=True` omit those details independently from the agent’s input. People still see who sent the reply.

## Delegated work

Ask for a bounded review with an explicit scope and expected result. With permission, an assistant can request a fresh child like this.

```xml
<garcon-script>
child = start_child_chat("Review the parser diff without editing files.")
return watch_child_turns([child])
</garcon-script>
```

Check direct children with `list_child_chats()` before starting another. Use `resume_child_chat(chat_id, prompt)` for a follow-up and `stop_child_chat(chat_id)` to stop work while retaining the chat. Copying history requires separate authority and leaves project files in place.

For a chat without a parent, use `start_chat(prompt)`. Continue an existing chat with `resume_chat(chat_id, prompt)` and check its `delivery` field. A `permission_mode` supplied with a resume applies to one turn. If you switch agents when resuming, Garcon saves the mode instead. Collect results with `watch_turns([turn])` or read one with `get_turn(turn)`. These calls have [separate permissions](/garcon-script/) from the child calls.

A watch stays silent while a helper waits for a permission or an answer. If a helper can ask, sleep with your own shell tool before checking `chat_status`; do not poll without sleeping first.

For two independent reviews and one combined report, [watch both child turns](/garcon-script/#collect-two-independent-reviews).

## Schedules and tickets

To create a [scheduled prompt](/schedules/) through Python, use the `schedules` rule for all writes. For [tickets](/tickets/), read the record before making a revision-dependent change such as a claim.

## Results and unknown outcomes

Admission is not completion. Match results to the requested child and turn. Use `watch_child_turns` to collect script results. For a legacy `<garcon-start-agent>` or `<garcon-resume-agent>` without `async="true"`, Garcon waits up to one hour for the child turn and then reports `result-unavailable` (`receipt-unavailable`). Available output may be best effort; parent deletion/reload or controller restart can disrupt pending callbacks without undoing child work.

When an outcome is unknown, inspect existing work before issuing a new start. A new request can create a second child. The [CLI](/cli/) exposes exact turn handles when automation needs precise completion tracking.
