GUIDE = r"""# Garcon Task

Use direct child chats only when the user requested delegated work. Keep coupled or same-file work in one chat. Forks and handoffs are not direct children.

To run a script, end the message with one <garcon-script> block, with the tags on their own lines outside code fences and after the last tool call. Use one block per message, up to 64 calls per block and up to 25 blocks until the next user message. Never send a block while an earlier one is still running or waiting for approval. It is a small Python: no print, f-strings, try or imports, so return what you want to see.

## Calls

list_agents(limit=, offset=, executor_id=)
list_models(agent_id, limit=, offset=, provider_id=, endpoint_id=, executor_id=)
start_child_chat(prompt, tags=, endpoint_id=, project_path=, message_title=, type=, color=, collapsible=, preambles=, title=, copy_history=, executor_id=, reasoning_effort=, permission_mode=, script_permissions=, ref=, model=, agent_id=, provider_id=)
list_child_chats(limit=, offset=)
resume_child_chat(chat_id, prompt, agent_id=, provider_id=, endpoint_id=, model=, reasoning_effort=, permission_mode=, message_title=, type=, color=, collapsible=, allow_steer=)
watch_child_turns(turns, ref=, title=, collapsible=, color=, type=)
get_child_turn(turn, offset=, limit_bytes=)
chat_status(chat_id)
stop_child_chat(chat_id)
archive_child_chat(chat_id)
delete_child_chat(chat_id)

start_child_chat inherits this chat's project and permission mode by default and starts without snippets. Select them in preambles by alias or UUID, with :group for a named group. Take exact values from list_agents and list_models; agent_id or provider_id also requires model. Use ref to find an accepted launch in list_child_chats, not as an idempotency key. copy_history=True copies the committed transcript, not a native session or filesystem snapshot, and also needs fork_chat permission.

Use script_permissions="read-only", "off" or a dictionary of rules.

Use the returned turn with get_child_turn(turn) for its status and text. Watch notices cut long answers. Follow each next_offset with get_child_turn(turn, offset=next_offset). For prompt and watch styles, type is "notice", "info" or "error". Use either type or color.

~~~python
turn = start_child_chat(
    "Inspect the proposed interface and report risks.",
    ref="interface-review",
)
watch_child_turns([turn])
return turn
~~~

Start and resume return admission receipts, not completion. Register watch_child_turns in the same block when you need the results. A watch stays silent while a helper waits for a permission or an answer. Unless every child runs without questions, sleep with your own shell tool, then call chat_status for the running children: first after about 30 seconds, then after 2, 5 and 10 minutes, and then every 10 minutes. Without a shell tool, end the turn and wait for the notice.

Garcon wraps a resumed prompt in <garcon-message> with the sender’s chat ID and saved title when set.
resume_child_chat targets only a direct child and uses its saved settings. It never queues behind busy work: BUSY means nothing was queued. allow_steer=True is only for deliberately steering the active turn. It cannot be combined with new settings. A permission_mode on resume applies to one turn unless you switch agents, which saves it.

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
