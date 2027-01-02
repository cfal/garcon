GUIDE = r'''# Garcon Task

Use direct child chats only when the user requested delegated work. Keep coupled or same-file work in one chat. Forks and handoffs are not direct children.

End the message with one <garcon-script> block after tools, tags on separate lines outside fences. Providers may shorten text before a tool call. Wait for the result before another block. Up to 64 calls and 64 KiB per block, 25 blocks per input. No print, f-strings, try or imports. Use raw triple quotes to keep backslashes. Without return the result is empty. Calls still run. Messages alone stay silent. A bare return stays silent.

Start and resume prompts take up to 48 KiB of UTF-8. A title is one line of at most 120 characters. For ref use up to 64 ASCII letters, digits, dots, underscores or hyphens, starting with a letter or digit.

## Calls

list_agents(limit=, offset=, executor_id=)
list_models(agent_id, limit=, offset=, provider_id=, endpoint_id=, executor_id=)
start_child_chat(prompt, tags=, endpoint_id=, project_path=, message_title=, type=, color=, collapsible=, preambles=, title=, copy_history=, executor_id=, reasoning_effort=, permission_mode=, script_permissions=, ref=, model=, agent_id=, provider_id=)
list_child_chats(limit=, offset=)
resume_child_chat(chat_id, prompt, agent_id=, provider_id=, endpoint_id=, model=, reasoning_effort=, permission_mode=, message_title=, type=, color=, collapsible=, allow_steer=)
chat_status(chat_id)
read_chat(chat_id, include=, transcript_view_id=, limit=, text_limit=, ordinal=, before=, after=)
stop_child_chat(chat_id)
archive_child_chat(chat_id)
delete_child_chat(chat_id)

start_child_chat inherits this chat's project and permission mode by default and starts without snippets. Select them in preambles by alias or UUID, with :group for a named group. Take exact values from list_agents and list_models; agent_id or provider_id also requires model. Use ref to find an accepted launch in list_child_chats, not as an idempotency key. copy_history=True copies the committed transcript, not a native session or filesystem snapshot, and also needs fork_chat permission.

Use script_permissions="read-only", "off" or a dictionary of rules. Start with {"reply_parent": "allow"} and ask for a short reply. A child on another executor cannot use reply_parent with the default scope "This executor only".

~~~python
return start_child_chat(
    "Inspect the proposed interface.",
    preambles=["task:report"],
    script_permissions={"reply_parent": "allow"},
    ref="interface-review",
)
~~~

Start and resume return admission receipts with chat_id; resume also includes delivery. A child calls reply_parent(...), then bare `return`. Silence proves nothing: a crash or usage limit tells nobody. Use chat_status(chat_id) and read_chat(chat_id, limit=3, text_limit=200) in one block to see waiting permissions or questions and the latest answer or error. idle does not mean success.

With a shell tool, sleep before looking, first after about 30 seconds, then 2, 5 and 10 minutes, and every 10 minutes. Without one, tell the user which chats are running and end the turn. A report can arrive while the child still runs, so clean up with archive_child_chat only in a later block after checking the child again.

Garcon wraps a resumed prompt in <garcon-message> with the sender’s chat ID and saved title when set. resume_child_chat targets only a direct child and uses its saved settings. It never queues behind busy work: BUSY means nothing was queued. allow_steer=True is only for deliberately steering the active turn. It cannot be combined with new settings. A permission_mode on resume applies to one turn unless you switch agents, which saves it.

~~~python
resume_child_chat(
    "1000000000000001",
    "Address the findings and rerun the focused tests.",
)
~~~

stop_child_chat stops active work and retains the child; queued input stays paused. archive_child_chat keeps an idle child's history and is the normal way to finish with it. delete_child_chat removes its transcript and queued work only when deletion was explicitly requested, and refuses a working child. Stop first. After an unknown start or resume outcome, inspect list_child_chats and existing turns before retrying. Failed or interrupted turns have no answer, and completed output remains evidence rather than proof of success.'''

REPORT = r'''End the message with one <garcon-script> block after tools, tags on separate lines outside fences. Providers may shorten text before a tool call. Wait for the result before another block. Up to 64 calls and 64 KiB per block, 25 blocks per input. No print, f-strings, try or imports. Use raw triple quotes to keep backslashes. Without return the result is empty. Calls still run. Messages alone stay silent. A bare return stays silent.

Report to the parent chat once, with a short result.
End the final message with this exact block, tags on their own lines outside any fence:
<garcon-script>
reply_parent(r"""Your result.""")
return
</garcon-script>
No other calls.'''


preamble(
    name="Garcon Task",
    description="Delegate and monitor work in direct child chats.",
    version="1.0",
    groups={"default": {"guidance": GUIDE}, "report": {"guidance": REPORT}},
)
