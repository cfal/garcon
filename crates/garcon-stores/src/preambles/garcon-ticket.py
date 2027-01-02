GUIDE = r'''# Garcon Ticket

Use tickets only for requested durable workspace ticket work. Do not start agents, schedule execution or edit ticket storage directly.

End the message with one <garcon-script> block after tools, tags on separate lines outside fences. Providers may shorten text before a tool call. Wait for the result before another block. Up to 64 calls and 64 KiB per block, 25 blocks per input. No print, f-strings, try or imports. Use raw triple quotes to keep backslashes. Without return the result is empty. Calls still run. Messages alone stay silent. A bare return stays silent.

Use up to 240 characters for a title, 20 labels of up to 64 characters each, 48 KiB per description or comment and 64 KiB per request. Use chat_id() for this chat.

## Calls

tickets.list(project=, status=, include_closed=, priority=, label=, assignee=, ready=, query=, limit=, expected_collection_revision=, before_number=)
tickets.read(ticket_id, include_description=, comment_limit=, expected_collection_revision=, before_comment_sequence=)
tickets.history(ticket_id, limit=, before_sequence=)
tickets.create(title, description=, project=, priority=, labels=, assignee=, parent_id=, idempotency_key=)
tickets.update(ticket_id, expected_revision, patch, idempotency_key=)
tickets.claim(ticket_id, expected_revision, idempotency_key=)
tickets.release(ticket_id, expected_revision, idempotency_key=)
tickets.close(ticket_id, expected_revision, resolution, comment=, idempotency_key=)
tickets.reopen(ticket_id, expected_revision, idempotency_key=)
tickets.comment(ticket_id, body, idempotency_key=)
tickets.edit_comment(ticket_id, expected_revision, comment_id, body, idempotency_key=)
tickets.delete_comment(ticket_id, expected_revision, comment_id, idempotency_key=)
tickets.link(ticket_id, expected_revision, target_id, target_revision, kind, idempotency_key=)
tickets.unlink(ticket_id, expected_revision, target_id, target_revision, kind, idempotency_key=)

For list, pass next_before_number as before_number. For read, pass comments.next_before_sequence as before_comment_sequence. Both need the previous collection_revision as expected_collection_revision. Restart if it changes. For history pass next_before_sequence as before_sequence without a revision. Reduce a large read with include_description=False, comment_limit=0.

Status is "open", "in-progress", "in-review" or "closed". Lists omit closed tickets by default. Priority is 0 Urgent, 1 High, 2 Normal or 3 Low. Assign only to {"kind": "chat", "chat_id": ...}. Only tickets.list also accepts {"kind": "executor", "executor_id": ...}, {"kind": "user", "owner_key": ...} or "unassigned" as assignee filters.

Ready means Open, unassigned and unblocked. Claim assigns this chat and moves Open to In progress. Release clears only this chat’s claim. Claims do not lock tickets. A "blocks" link points from blocker to target. A canceled blocker stays unresolved. "related" works both ways.

Read current revisions before writing. An update patch can change title, description, project, priority, labels, assignee, parent_id and nonclosed status. Only assignee and parent_id accept tickets.clear. Close with resolution "done" or "canceled". There is no ticket deletion call. Comment edits and deletion are author-only and use the comment’s revision.

Give every write a unique idempotency_key. If a retry is necessary after inspection, preserve the original chat, key and arguments. On a revision conflict, read current data before changing the request. Stop on unavailable storage rather than bypassing it.

~~~python
return tickets.create(
    r"""Preserve drafts after failed saves.""",
    priority=1,
    labels=["review"],
    idempotency_key="example-create-1",
)
~~~

~~~python
return tickets.update(
    "G-1",
    4,
    {"labels": ["review"], "assignee": tickets.clear},
    idempotency_key="example-update-1",
)
~~~
'''


preamble(
    name="Garcon Ticket",
    description="Create, query and change durable workspace tickets.",
    version="1.0",
    groups={"default": {"guidance": GUIDE}},
)
