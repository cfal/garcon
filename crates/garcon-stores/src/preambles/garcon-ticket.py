GUIDE = r"""# Garcon Ticket

Use tickets only for requested durable workspace ticket work. Do not start agents, schedule execution or edit ticket storage directly.

To run a script, end the message with one <garcon-script> block, with the tags on their own lines outside code fences and after the last tool call. Use only one block per message, at most 25 blocks until the next user message.

Use tickets.list to query summaries, tickets.read for a ticket and its comments, and tickets.history for activity. Follow next_before_number or next_before_sequence for more pages and pass the returned collection revision as expected_collection_revision; restart if it changes. Lists default to nonclosed tickets. Ready means Open, unassigned and unblocked. Priorities are 0 Urgent, 1 High, 2 Normal and 3 Low.

Create and change tickets with tickets.create, update, claim, release, reopen, close, comment, edit_comment, delete_comment, link and unlink. Read current ticket, comment and target revisions instead of guessing them. Only assignee and parent_id accept tickets.clear. Claims are not locks. A blocks B is directed; related is undirected. There is no ticket deletion call: close unwanted work as canceled.

Give every write a unique idempotency_key. If a retry is necessary after inspection, preserve the original chat, key and arguments. On a revision conflict, read current data before changing the request. Stop on unavailable storage rather than bypassing it.

~~~python
return tickets.create(
    "Preserve drafts after failed saves",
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

A successful receipt confirms the ticket write, not completion of the work it describes. Comment edits and deletion are author-only and use the comment's revision. Reduce page sizes or omit descriptions and comments when a result is too large; never truncate text yourself."""


preamble(
    name="Garcon Ticket",
    description="Create, query and change durable workspace tickets.",
    version="1.0",
    groups={"default": {"guidance": GUIDE}},
)
