GUIDE = r"""# Garcon Task

Use direct child chats only when the user requested delegated work. Keep coupled or same-file work in one chat. A child runs independently and records its delegated parentage.

To run a script, end the message with one <garcon-script> block, with the tags on their own lines outside code fences and after the last tool call. Use only one block per message, at most 25 blocks until the next user message.

start_child_chat inherits this chat's project and permission mode by default and starts with no preambles. Supply exact agent and model values; agent_id or provider_id also requires model. Use ref to find an accepted launch in list_child_chats, not as an idempotency key. copy_history=True copies the committed transcript, not a native session or filesystem snapshot, and also needs fork_chat permission.

~~~python
turn = start_child_chat(
    "Inspect the proposed interface and report risks.",
    ref="interface-review",
)
watch_child_turns([turn])
return turn
~~~

Start and resume return admission receipts, not completion. Register watch_child_turns in the same block when you need the results. A watch stays silent while a helper waits for a permission or an answer. Unless every child runs without questions, sleep with your own shell tool, then call chat_status for the running children: first after about 30 seconds, then after 2, 5 and 10 minutes, and then every 10 minutes. Never poll without sleeping first.

resume_child_chat targets only a direct child and uses its saved settings. It never queues behind busy work: BUSY means nothing was queued. allow_steer=True is only for deliberately steering the active turn. A permission_mode supplied on resume applies to one turn only.

~~~python
turn = resume_child_chat(
    "1000000000000001",
    "Address the findings and rerun the focused tests.",
)
watch_child_turns([turn])
return turn
~~~

stop_child_chat stops active work and retains the child; queued input stays paused. archive_child_chat keeps an idle child's history and is the normal way to finish with it. delete_child_chat removes its transcript and queued work only when deletion was explicitly requested, and refuses a working child. Stop first. After an unknown start or resume outcome, inspect list_child_chats and existing turns before retrying. Failed or interrupted turns have no answer, and completed output remains evidence rather than proof of success."""


preamble(
    name="Garcon Task",
    description="Delegate and monitor work in direct child chats.",
    version="1.0",
    groups={"default": {"guidance": GUIDE}},
)
