---
title: "Agent-authored commands"
description: "Understand Garcon's in-band agent commands for identity, messages, delegated work, schedules and durable tickets."
---

Agent commands are typed requests emitted by an assistant inside a Garcon chat. They are not composer slash commands, terminal commands or arbitrary XML accepted from quoted documents.

## Placement and controls

A command must touch the physical beginning or end of an assistant message, outside a code fence. Attributes use double quotes and XML escaping. Garcon recognizes valid envelopes, removes their markup from conversational presentation and records request/result evidence.

The examples in this manual are fenced and inert. Users should normally ask an agent with [Garcon Skills](/skills/) or an appropriate preamble to perform the task, rather than pasting raw markup into a user prompt expecting execution.

Enable or restrict these operations under **Settings > Server > General**. The master switch and individual identity, messaging, start, resume, schedule and ticket gates are separate. Disabling commands does not cancel previously admitted work or disable human ticket management.

## Identity and messages

```xml
<garcon-get-chat-id />
```

Garcon supplies the current chat's identity. An agent must not guess an ID from paths or surrounding text.

```xml
<garcon-send-message to="1785337200123456" hide-sender="false">
The parser checks passed. Please review the error path.
</garcon-send-message>
```

Messages target existing chats, up to 16 recipients. Sender provenance is visible unless anonymity is explicitly requested. Sending context is not the same as starting a new agent task.

## Delegated work

```xml
<garcon-start-agent ref="review-parser" agent="codex" model="MODEL_ID">
Review the parser diff without editing files. Report concrete findings.
</garcon-start-agent>
```

Replace `MODEL_ID` with an exact available model. A child inherits the parent's project and permission context; native session state and files are not copied. A `fork="true"` request copies committed transcript context, not a filesystem snapshot. Delegated starts use no preambles.

The raw protocol supports parent-route inheritance when route attributes are omitted. Supplying `agent` or `provider` requires `model`. The companion `garcon-task` policy deliberately requires exact agent and model selections. Do not use protocol permissiveness to bypass the skill's selection checks.

Resume addresses only a direct delegation child and keeps its saved settings:

```xml
<garcon-resume-agent ref="review-followup" chat-id="1785337200123456">
Check the added regression test.
</garcon-resume-agent>
```

A busy or unavailable child rejects resume; this command does not steer or queue. Stop uses `<garcon-stop-agent chat-id="..." />`; `remove="true"` also deletes the child. Stop/removal are fire-and-forget, so silence does not confirm completion.

## Schedules and tickets

`garcon-schedule` creates future or recurring prompts for the current chat. Read [scheduling](/schedules/) for bounds, busy policy and pause behavior.

Ticket commands cover list/read/history/create/update/claim/release/reopen/close, comments and relationships. Mutations use refs and current revisions. Read current state before changing it; after an unknown outcome, retry the identical operation with the same identity only under the ticket protocol. See [tickets](/tickets/) and the companion skill reference.

## Results and unknown outcomes

Admission is not completion. Correlate injected results using the request identity, not prose or ref alone. Available output may be best effort; parent deletion/reload or controller restart can disrupt pending callbacks without undoing child work.

When an outcome is unknown, inspect existing work before issuing a new start. A new request can create a second child. The [CLI](/cli/) exposes exact turn handles when automation needs precise completion tracking.
